//! Fork harness for the OrbitProvider switch.
//!
//! Reusable pieces for any fork test that needs Orbit's module provider live on
//! a local Base fork:
//!
//! * [`spawn_base_fork`]: a fresh Anvil fork of Base at the latest block, from
//!   the test RPC `ORBIT_E2E_RPC_BASE`, run by a pinned Anvil: the raw Base
//!   Anvil in `RC23_BASE_ANVIL`, else Orbit's pinned Base Anvil in
//!   `ORBIT_E2E_BASE_ANVIL` (staged by `scripts/stage-base-anvil.sh`). Stock
//!   Anvil from PATH is the unpinned last resort.
//! * [`orbit_provider_on_fork`]: OrbitProvider at its production address,
//!   either already on chain or deployed on the fork from the vendored creation
//!   code (`tests/fixtures/orbit_provider/`) by CREATE2 with the production
//!   args `(admin, factory)`. [`deploy_orbit_provider`] deploys a second copy
//!   with a test key as admin (for negative cases).
//! * [`grant_create_module_role`]: Makina's role-2 grant on the AccessManager,
//!   made by impersonating the real admin found from `getRoleAdmin` and the
//!   `RoleGranted` logs (honouring the admin's execution delay with `schedule`
//!   and a time warp). If no admin is found it falls back to a labelled stub
//!   ([`RoleGrant::Stubbed`]).
//! * small Safe/eth_call helpers that keep revert data.
//!
//! Nothing here sends to the upstream RPC: every write goes to the local fork.
use alloy::{
    network::{EthereumWallet, TransactionBuilder},
    node_bindings::AnvilInstance,
    primitives::{Address, B256, Bytes, U256, address},
    providers::{Provider, ProviderBuilder},
    rpc::types::{Filter, TransactionRequest},
    signers::local::PrivateKeySigner,
    sol,
    sol_types::{SolCall, SolEvent, SolValue},
};
use orbit_mcp::chain::provider::RootProvider;

/// The new ModuleFactory (`0xDB29…`), whose `createModule` OrbitProvider calls.
pub(crate) const MAKINA_FACTORY_V2: Address = address!("DB2999734138c9a461d70Aa2FC5a20191a5CdeDA");
/// The legacy factory Orbit used before OrbitProvider; the proof reads it only
/// to show a new module is not registered there.
pub(crate) const LEGACY_FACTORY: Address = address!("6d4131Ca2c0417D29760D2e860dE62D432C3F5eB");
/// 0xDB29's `authority()`.
pub(crate) const ACCESS_MANAGER: Address = address!("c47dA204836966d29Bec7e6f7a2063aa1A52Df33");
/// 0xDB29's `registry()`.
pub(crate) const REGISTRY_V2: Address = address!("2967EF24C780e22FD794c0f6dBA91f4643Fbb447");
/// `createModule((…),(address,uint256),bytes32,bytes32)`.
pub(crate) const CREATE_MODULE_SELECTOR: [u8; 4] = alloy::hex!("4787a794");
/// The AccessManager role that `createModule` requires.
pub(crate) const CREATE_MODULE_ROLE: u64 = 2;
/// Block of the AccessManager's deployment on Base, where its initial
/// `RoleGranted` logs are.
pub(crate) const ACCESS_MANAGER_DEPLOY_BLOCK_BASE: u64 = 51_951_266;
/// How far past the deployment block the `RoleGranted` scan reads.
const ROLE_LOG_WINDOW: u64 = 20_000;
const ROLE_LOG_CHUNK: u64 = 2_000;
/// Upper bound on any single wait on the fork (a receipt, a log chunk, an
/// upstream-backed read); a wait past this fails loudly instead of hanging.
pub(crate) const FORK_WAIT: std::time::Duration = std::time::Duration::from_secs(90);

/// Await `fut` for at most [`FORK_WAIT`], panicking with `what` on timeout.
pub(crate) async fn bounded<T>(what: &str, fut: impl std::future::IntoFuture<Output = T>) -> T {
    match tokio::time::timeout(FORK_WAIT, fut.into_future()).await {
        Ok(v) => v,
        Err(_) => panic!("fork harness: {what} did not finish within {FORK_WAIT:?}"),
    }
}

/// The vendored OrbitProvider build (see `scripts/vendor-orbit-provider.sh`).
pub(crate) const PROVIDER_FIXTURE: &str = include_str!("../fixtures/orbit_provider/b17ab20.json");
/// keccak256 of the vendored creation code (metadata-free build).
pub(crate) const CREATION_CODE_HASH: B256 =
    alloy::primitives::b256!("b33e9ac7d0de36b0f1e6dc25097e4c0e5ca34a04bc14499dfdcd042309e4521c");
/// keccak256 of creation code ++ abi.encode(PRODUCTION_ADMIN, 0xDB29); the
/// CREATE2 address (`0xDC9B4F1b…bFFDe`) follows from it.
pub(crate) const INIT_CODE_HASH: B256 =
    alloy::primitives::b256!("8584fccdda4368effcb834b45f449a9ea34185a20f1f4f5ef357c912fcda5fa4");
/// The deterministic-deployment proxy OrbitProvider is deployed through.
pub(crate) const CREATE2_DEPLOYER: Address = address!("4e59b44847b379578588920cA78FbF26c0B4956C");
/// Production constructor args `(admin, factory)`.
pub(crate) const PRODUCTION_ADMIN: Address = address!("542FB86D43a18455578001293F01C8aC22B28463");

sol! {
    /// OrbitProvider's surface, from `src/interfaces/IOrbitProvider.sol` at the
    /// vendored commit. `createModuleFree(params, salt)` (no referral key, its
    /// own selector) is called with
    /// `module_factory::IOrbitProvider::createModuleFreeCall`.
    #[sol(rpc)]
    interface IOrbitProvider {
        function FEE_FREE() external view returns (uint256);
        function FEE_BASIC() external view returns (uint256);
        function FEE_PRO() external view returns (uint256);
        function ADMIN() external view returns (address);
        function FACTORY() external view returns (address);
        function ORBIT_REFERRAL_KEY() external view returns (bytes32);
        function predict(address safe, bytes32 salt) external view returns (address);
        function isOrbitModule(address module) external view returns (bool);
        function setFeeFree(address module) external;
        function setFeeBasic(address module) external;
        function setFeePro(address module) external;
        error NotSafe();
        error NotAdmin();
        error NotOrbitModule(address module);
        error ZeroProvider();
        error SameProvider();
        event ModuleDeployed(address indexed safe, address indexed module, bytes32 salt);
    }

    /// The OpenZeppelin AccessManager calls the harness needs.
    #[sol(rpc)]
    interface IForkAccessManager {
        function getRoleAdmin(uint64 roleId) external view returns (uint64);
        function getTargetFunctionRole(address target, bytes4 selector) external view returns (uint64);
        function hasRole(uint64 roleId, address account) external view returns (bool isMember, uint32 executionDelay);
        function canCall(address caller, address target, bytes4 selector) external view returns (bool immediate, uint32 delay);
        function grantRole(uint64 roleId, address account, uint32 executionDelay) external;
        function revokeRole(uint64 roleId, address account) external;
        function schedule(address target, bytes data, uint48 when) external returns (bytes32 operationId, uint32 nonce);
        function hashOperation(address caller, address target, bytes data) external view returns (bytes32);
        function getSchedule(bytes32 id) external view returns (uint48);
        event RoleGranted(uint64 indexed roleId, address indexed account, uint32 delay, uint48 since, bool newMember);
        error AccessManagedUnauthorized(address caller);
    }
}

/// A fresh, isolated Base fork at the latest block.
pub(crate) fn spawn_base_fork() -> AnvilInstance {
    let upstream = std::env::var("ORBIT_E2E_RPC_BASE")
        .expect("Set ORBIT_E2E_RPC_BASE, the explicit Base test RPC used by the fork tests");
    let pinned = ["RC23_BASE_ANVIL", "ORBIT_E2E_BASE_ANVIL"]
        .into_iter()
        .find_map(|var| std::env::var(var).ok().filter(|p| !p.is_empty()));
    let anvil = match pinned {
        Some(path) => alloy::node_bindings::Anvil::at(path).arg("--base"),
        None => {
            eprintln!(
                "fork harness: no pinned Anvil (RC23_BASE_ANVIL / ORBIT_E2E_BASE_ANVIL); \
                 using the unpinned stock anvil on PATH"
            );
            alloy::node_bindings::Anvil::new()
        }
    };
    anvil
        .fork(upstream)
        .timeout(120_000)
        .try_spawn()
        .expect("an Anvil fork of Base")
}

/// The fork's read provider.
pub(crate) fn reader(fork: &AnvilInstance) -> RootProvider {
    ProviderBuilder::new()
        .connect_http(fork.endpoint().parse().expect("endpoint"))
        .erased()
}

/// A provider that signs as `key`, funded with 100 ETH on the fork.
pub(crate) async fn funded_signer(
    fork: &AnvilInstance,
    reader: &RootProvider,
    key: PrivateKeySigner,
) -> RootProvider {
    set_balance(reader, key.address()).await;
    ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(key))
        .connect_http(fork.endpoint().parse().expect("endpoint"))
        .erased()
}

pub(crate) async fn set_balance(reader: &RootProvider, who: Address) {
    reader
        .raw_request::<_, serde_json::Value>(
            "anvil_setBalance".into(),
            (who, U256::from(10u64).pow(U256::from(20))),
        )
        .await
        .expect("anvil_setBalance");
}

/// The vendored creation bytecode and the commit it was built from.
pub(crate) fn provider_creation_code() -> (Vec<u8>, String) {
    let doc: serde_json::Value = serde_json::from_str(PROVIDER_FIXTURE).expect("fixture JSON");
    let code = alloy::hex::decode(doc["bytecode"].as_str().expect("bytecode")).expect("hex");
    assert_eq!(
        alloy::primitives::keccak256(&code),
        CREATION_CODE_HASH,
        "the vendored creation code is not Curator's published build"
    );
    (code, doc["commit"].as_str().expect("commit").to_string())
}

/// Deploy OrbitProvider(admin, 0xDB29) on the fork.
pub(crate) async fn deploy_orbit_provider(signed: &RootProvider, admin: Address) -> Address {
    let (mut code, _) = provider_creation_code();
    code.extend_from_slice(&(admin, MAKINA_FACTORY_V2).abi_encode());
    let receipt = signed
        .send_transaction(TransactionRequest::default().with_deploy_code(code))
        .await
        .expect("send the OrbitProvider deployment")
        .with_timeout(Some(FORK_WAIT))
        .get_receipt()
        .await
        .expect("deployment receipt");
    assert!(receipt.status(), "OrbitProvider deployment reverted");
    let provider = receipt.contract_address.expect("a created contract");
    let p = IOrbitProvider::new(provider, signed);
    assert_eq!(p.FACTORY().call().await.unwrap(), MAKINA_FACTORY_V2);
    assert_eq!(p.ADMIN().call().await.unwrap(), admin);
    provider
}

/// The production OrbitProvider address (the same on Base, Ethereum and
/// HyperEVM).
pub(crate) const PROVISIONAL_ORBIT_PROVIDER: Address =
    orbit_mcp::chain::module_factory::ORBIT_PROVIDER;

/// The provider a fork proof runs against, always at
/// [`PROVISIONAL_ORBIT_PROVIDER`]: the deployed contract if it has code, else
/// the vendored build deployed on the fork by CREATE2 through
/// [`CREATE2_DEPLOYER`] (salt 0, production args), which must land on that
/// address. Returns `(provider, deployed_here)`.
pub(crate) async fn orbit_provider_on_fork(signed: &RootProvider) -> (Address, bool) {
    let code = signed
        .get_code_at(PROVISIONAL_ORBIT_PROVIDER)
        .await
        .expect("read the provisional provider's code");
    let deployed_here = code.is_empty();
    if deployed_here {
        let (mut init, _) = provider_creation_code();
        init.extend_from_slice(&(PRODUCTION_ADMIN, MAKINA_FACTORY_V2).abi_encode());
        assert_eq!(
            alloy::primitives::keccak256(&init),
            INIT_CODE_HASH,
            "init-code hash differs from the published freeze"
        );
        assert_eq!(
            CREATE2_DEPLOYER.create2(B256::ZERO, alloy::primitives::keccak256(&init)),
            PROVISIONAL_ORBIT_PROVIDER,
            "the vendored build does not land on the provisional address"
        );
        let mut data = B256::ZERO.to_vec();
        data.extend_from_slice(&init);
        let receipt = signed
            .send_transaction(
                TransactionRequest::default()
                    .to(CREATE2_DEPLOYER)
                    .input(data.into()),
            )
            .await
            .expect("send the CREATE2 deployment")
            .with_timeout(Some(FORK_WAIT))
            .get_receipt()
            .await
            .expect("receipt");
        assert!(receipt.status(), "CREATE2 deployment reverted");
        assert!(
            !signed
                .get_code_at(PROVISIONAL_ORBIT_PROVIDER)
                .await
                .unwrap()
                .is_empty(),
            "no code at the provisional address after CREATE2"
        );
    }
    let p = IOrbitProvider::new(PROVISIONAL_ORBIT_PROVIDER, signed);
    assert_eq!(p.FACTORY().call().await.unwrap(), MAKINA_FACTORY_V2);
    assert_eq!(p.ADMIN().call().await.unwrap(), PRODUCTION_ADMIN);
    (PROVISIONAL_ORBIT_PROVIDER, deployed_here)
}

/// How the role-2 grant was obtained. A stub is never reported as a grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RoleGrant {
    /// The real AccessManager granted the role: `admin` (a holder of
    /// `admin_role`) was impersonated; `execution_delay` seconds were warped
    /// through a scheduled operation when non-zero.
    Granted {
        admin: Address,
        admin_role: u64,
        execution_delay: u32,
    },
    /// STUB: no admin was found, so the AccessManager's code was replaced by
    /// an allow-all `canCall` that answers `(true, 0)` to every caller. Proves
    /// the provider's mechanics only; says nothing about Makina's grant.
    Stubbed,
    /// Makina's real grant was already live on the forked chain.
    AlreadyLive,
}

/// Grant `createModule`'s role to `provider` on the fork and assert
/// `canCall(provider, 0xDB29, 0x4787a794) == (true, 0)`.
pub(crate) async fn grant_create_module_role(
    reader: &RootProvider,
    provider: Address,
) -> RoleGrant {
    let am = IForkAccessManager::new(ACCESS_MANAGER, reader);
    let role = am
        .getTargetFunctionRole(MAKINA_FACTORY_V2, CREATE_MODULE_SELECTOR.into())
        .call()
        .await
        .expect("getTargetFunctionRole");
    assert_eq!(
        role, CREATE_MODULE_ROLE,
        "createModule's role moved; the grant below would target the wrong role"
    );
    let admin_role = am.getRoleAdmin(role).call().await.expect("getRoleAdmin");
    // If Makina's real grant is live, the fork already answers (true, 0): use
    // it as is.
    let live = am
        .canCall(provider, MAKINA_FACTORY_V2, CREATE_MODULE_SELECTOR.into())
        .call()
        .await
        .expect("canCall");
    if live.immediate {
        return RoleGrant::AlreadyLive;
    }
    let grant = match find_role_holder(reader, admin_role).await {
        Some((admin, execution_delay)) => {
            grant_as(reader, admin, role, provider, execution_delay).await;
            RoleGrant::Granted {
                admin,
                admin_role,
                execution_delay,
            }
        }
        None => {
            stub_access_manager(reader).await;
            RoleGrant::Stubbed
        }
    };
    let answer = am
        .canCall(provider, MAKINA_FACTORY_V2, CREATE_MODULE_SELECTOR.into())
        .call()
        .await
        .expect("canCall");
    assert!(
        answer.immediate && answer.delay == 0,
        "canCall(provider, 0xDB29, createModule) = ({}, {}) after {grant:?}",
        answer.immediate,
        answer.delay
    );
    grant
}

/// A current member of `role`, with its execution delay. Candidates come from
/// the `RoleGranted` logs after the AccessManager's deployment and from the
/// factory's `defaultProvider()`; each is checked with `hasRole` on the fork.
/// Prefers the smallest delay.
async fn find_role_holder(reader: &RootProvider, role: u64) -> Option<(Address, u32)> {
    let mut candidates: Vec<Address> = Vec::new();
    let head = reader.get_block_number().await.ok()?;
    let mut from = ACCESS_MANAGER_DEPLOY_BLOCK_BASE;
    let end = (ACCESS_MANAGER_DEPLOY_BLOCK_BASE + ROLE_LOG_WINDOW).min(head);
    while from <= end {
        let to = (from + ROLE_LOG_CHUNK - 1).min(end);
        let filter = Filter::new()
            .address(ACCESS_MANAGER)
            .event_signature(IForkAccessManager::RoleGranted::SIGNATURE_HASH)
            .topic1(B256::from(U256::from(role)))
            .from_block(from)
            .to_block(to);
        // A chunk the upstream refuses (429s) or that times out is skipped:
        // every candidate is re-checked with hasRole below anyway.
        if let Ok(Ok(logs)) = tokio::time::timeout(FORK_WAIT, reader.get_logs(&filter)).await {
            for log in logs {
                if let Some(t) = log.topics().get(2) {
                    candidates.push(Address::from_word(*t));
                }
            }
        }
        from = to + 1;
    }
    if let Ok(p) = orbit_mcp::chain::module_factory::IModuleFactory::new(MAKINA_FACTORY_V2, reader)
        .defaultProvider()
        .call()
        .await
    {
        candidates.push(p);
    }
    candidates.sort();
    candidates.dedup();
    let am = IForkAccessManager::new(ACCESS_MANAGER, reader);
    let mut best: Option<(Address, u32)> = None;
    for c in candidates {
        if let Ok(r) = am.hasRole(role, c).call().await
            && r.isMember
            && best.is_none_or(|(_, d)| r.executionDelay < d)
        {
            best = Some((c, r.executionDelay));
        }
    }
    best
}

/// `admin` grants `role` to `account` with no execution delay. An admin with
/// an execution delay must schedule first; the fork warps past the delay.
async fn grant_as(reader: &RootProvider, admin: Address, role: u64, account: Address, delay: u32) {
    let data = IForkAccessManager::grantRoleCall {
        roleId: role,
        account,
        executionDelay: 0,
    }
    .abi_encode();
    admin_call(reader, admin, delay, data).await;
}

/// `admin` (a holder of `role`'s admin role with `delay`) calls the
/// AccessManager with `data`. With a non-zero delay the call is scheduled
/// first (or an identical operation already scheduled on the live chain is
/// reused; rescheduling reverts with AccessManagerAlreadyScheduled), then the
/// fork warps past the operation's own timepoint before executing it.
async fn admin_call(reader: &RootProvider, admin: Address, delay: u32, data: Vec<u8>) {
    reader
        .raw_request::<_, serde_json::Value>("anvil_impersonateAccount".into(), (admin,))
        .await
        .expect("impersonate the AccessManager admin");
    set_balance(reader, admin).await;
    if delay > 0 {
        let schedule = IForkAccessManager::scheduleCall {
            target: ACCESS_MANAGER,
            data: data.clone().into(),
            when: alloy::primitives::Uint::<48, 1>::ZERO,
        }
        .abi_encode();
        if let Err(e) = try_send_as(reader, admin, ACCESS_MANAGER, schedule).await {
            assert!(
                e.contains("0x813e9459") || e.contains("813e9459"),
                "scheduling the AccessManager call failed for another reason: {e}"
            );
        }
        // Warp to the scheduled timepoint (which a live schedule may have
        // set later than now + delay), never less than the delay itself.
        let am = IForkAccessManager::new(ACCESS_MANAGER, reader);
        let id = bounded(
            "hashOperation",
            am.hashOperation(admin, ACCESS_MANAGER, data.clone().into())
                .call(),
        )
        .await
        .expect("hashOperation");
        let timepoint: u64 = bounded("getSchedule", am.getSchedule(id).call())
            .await
            .expect("getSchedule")
            .to();
        assert!(
            timepoint != 0,
            "the AccessManager operation is not scheduled"
        );
        let now = bounded(
            "the fork's latest block",
            reader.get_block_by_number(Default::default()),
        )
        .await
        .expect("latest block")
        .expect("a latest block")
        .header
        .timestamp;
        let warp = timepoint.saturating_sub(now).max(u64::from(delay)) + 1;
        reader
            .raw_request::<_, serde_json::Value>("evm_increaseTime".into(), (warp,))
            .await
            .expect("warp past the admin's execution delay");
        reader
            .raw_request::<_, serde_json::Value>("evm_mine".into(), ())
            .await
            .expect("mine");
    }
    send_as(reader, admin, ACCESS_MANAGER, data).await;
    reader
        .raw_request::<_, serde_json::Value>("anvil_stopImpersonatingAccount".into(), (admin,))
        .await
        .expect("stop impersonating");
}

/// Close `createModule` for `provider` on the fork when Makina's real grant is
/// already live, so a test can still prove the closed route first: the real
/// admin revokes role 2 (scheduled and warped like the grant). Returns whether
/// a live grant was revoked. Used by `tests/e2e_orbit_provider_switch.rs` only.
#[allow(dead_code)]
pub(crate) async fn revoke_live_create_module_role(
    reader: &RootProvider,
    provider: Address,
) -> bool {
    let am = IForkAccessManager::new(ACCESS_MANAGER, reader);
    let live = bounded(
        "canCall",
        am.canCall(provider, MAKINA_FACTORY_V2, CREATE_MODULE_SELECTOR.into())
            .call(),
    )
    .await
    .expect("canCall");
    if !live.immediate {
        return false;
    }
    let admin_role = am
        .getRoleAdmin(CREATE_MODULE_ROLE)
        .call()
        .await
        .expect("getRoleAdmin");
    let (admin, delay) = find_role_holder(reader, admin_role)
        .await
        .expect("an admin to revoke the live role-2 grant on the fork");
    let data = IForkAccessManager::revokeRoleCall {
        roleId: CREATE_MODULE_ROLE,
        account: provider,
    }
    .abi_encode();
    admin_call(reader, admin, delay, data).await;
    let after = am
        .canCall(provider, MAKINA_FACTORY_V2, CREATE_MODULE_SELECTOR.into())
        .call()
        .await
        .expect("canCall");
    assert!(!after.immediate, "role 2 still live after the fork revoke");
    true
}

/// A transaction from an impersonated `from` with an explicit nonce.
///
/// Alloy's cached nonce manager advances even when a send fails, so the next
/// send would carry a nonce too high and Anvil would park it; reading the
/// pending nonce for every impersonated send avoids that.
async fn impersonated_tx(
    reader: &RootProvider,
    from: Address,
    to: Address,
    data: Vec<u8>,
) -> TransactionRequest {
    let nonce = bounded(
        "the impersonated account's nonce",
        reader.get_transaction_count(from).pending(),
    )
    .await
    .expect("nonce");
    TransactionRequest::default()
        .from(from)
        .to(to)
        .nonce(nonce)
        .input(data.into())
}

/// Like [`send_as`], but returns the error text instead of panicking. The
/// call is simulated first, so a reverting call is never sent.
pub(crate) async fn try_send_as(
    reader: &RootProvider,
    from: Address,
    to: Address,
    data: Vec<u8>,
) -> Result<(), String> {
    let tx = impersonated_tx(reader, from, to, data).await;
    bounded("simulating an impersonated call", reader.call(tx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let pending = bounded("sending an impersonated call", reader.send_transaction(tx))
        .await
        .map_err(|e| e.to_string())?;
    let receipt = pending
        .with_timeout(Some(FORK_WAIT))
        .get_receipt()
        .await
        .map_err(|e| e.to_string())?;
    if receipt.status() {
        Ok(())
    } else {
        Err(format!("impersonated call from {from} to {to} reverted"))
    }
}

/// Send `data` to `to` from an impersonated `from`; asserts success.
pub(crate) async fn send_as(reader: &RootProvider, from: Address, to: Address, data: Vec<u8>) {
    let tx = impersonated_tx(reader, from, to, data).await;
    let receipt = bounded("sending an impersonated call", reader.send_transaction(tx))
        .await
        .expect("send as impersonated account")
        .with_timeout(Some(FORK_WAIT))
        .get_receipt()
        .await
        .expect("receipt (bounded)");
    assert!(
        receipt.status(),
        "impersonated call from {from} to {to} reverted"
    );
}

/// STUB fallback: replace the AccessManager's code with
/// `mstore(0, 1) return(0, 64)`, i.e. `canCall(...) == (true, 0)` for anyone.
async fn stub_access_manager(reader: &RootProvider) {
    eprintln!(
        "STUB: no AccessManager admin found on the fork; canCall is stubbed to (true, 0). \
         This proves OrbitProvider's mechanics, NOT Makina's role-2 grant."
    );
    reader
        .raw_request::<_, serde_json::Value>(
            "anvil_setCode".into(),
            (
                ACCESS_MANAGER,
                Bytes::from_static(&alloy::hex!("600160005260406000f3")),
            ),
        )
        .await
        .expect("anvil_setCode");
}

/// `eth_call` from `from`, keeping the revert data on failure.
pub(crate) async fn call_from(
    reader: &RootProvider,
    from: Address,
    to: Address,
    data: Vec<u8>,
) -> Result<Bytes, Option<Bytes>> {
    // The default fillers price gas; a Safe or a zero address holds no ETH.
    set_balance(reader, from).await;
    reader
        .call(
            TransactionRequest::default()
                .from(from)
                .to(to)
                .input(data.into()),
        )
        .await
        .map_err(|e| {
            let data = e.as_error_resp().and_then(|p| p.as_revert_data());
            if data.is_none() {
                eprintln!("eth_call to {to} from {from} failed without revert data: {e}");
            }
            data
        })
}

/// The Safe executes one call (`operation` 0 = call, 1 = delegatecall) with
/// the sender's pre-validated signature. Returns whether the receipt
/// succeeded; on failure the reason ([`try_safe_exec`]) goes to stderr.
pub(crate) async fn safe_exec(
    signed: &RootProvider,
    safe: Address,
    owner: Address,
    to: Address,
    data: Vec<u8>,
    operation: u8,
) -> bool {
    match try_safe_exec(signed, safe, owner, to, data, operation).await {
        Ok(()) => true,
        Err(why) => {
            eprintln!("safe_exec: {why}");
            false
        }
    }
}

/// [`safe_exec`] that says why it failed: a refused send (its error), or a
/// reverted receipt replayed as `eth_call` at the state the receipt left, so
/// the Safe's own revert (e.g. `GS013`) and, for a plain call, the inner
/// target's revert are decoded.
pub(crate) async fn try_safe_exec(
    signed: &RootProvider,
    safe: Address,
    owner: Address,
    to: Address,
    data: Vec<u8>,
    operation: u8,
) -> Result<(), String> {
    use orbit_mcp::chain::module::ISafe;
    let exec = ISafe::execTransactionCall {
        to,
        value: U256::ZERO,
        data: data.clone().into(),
        operation,
        safeTxGas: U256::ZERO,
        baseGas: U256::ZERO,
        gasPrice: U256::ZERO,
        gasToken: Address::ZERO,
        refundReceiver: Address::ZERO,
        signatures: orbit_mcp::onboard::deploy::prevalidated_signature(owner).into(),
    }
    .abi_encode();
    let tx = TransactionRequest::default()
        .from(owner)
        .to(safe)
        .input(exec.clone().into())
        .with_gas_limit(3_000_000);
    let pending = match bounded("sending execTransaction", signed.send_transaction(tx)).await {
        Ok(p) => p,
        Err(e) => return Err(format!("execTransaction was not sent: {e}")),
    };
    let receipt = match pending.with_timeout(Some(FORK_WAIT)).get_receipt().await {
        Ok(r) => r,
        Err(e) => return Err(format!("execTransaction sent, no receipt: {e}")),
    };
    if receipt.status() {
        return Ok(());
    }
    let reader = signed;
    let outer = call_from(reader, owner, safe, exec).await;
    let mut why = format!(
        "execTransaction reverted on chain (tx {}, gas used {}); replayed: {}",
        receipt.transaction_hash,
        receipt.gas_used,
        describe_call(&outer)
    );
    if operation == 0 {
        let inner = call_from(reader, safe, to, data).await;
        why.push_str(&format!(
            "; the inner call from the Safe to {to}: {}",
            describe_call(&inner)
        ));
    }
    Err(why)
}

/// An `eth_call` outcome in words: `ok`, or the revert data with its
/// decoded error (Error(string), or Orbit's module/weiroll error table).
pub(crate) fn describe_call(r: &Result<Bytes, Option<Bytes>>) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err(None) => "reverted without revert data".into(),
        Err(Some(d)) => format!("reverted {}", describe_revert(d)),
    }
}

pub(crate) fn describe_revert(d: &[u8]) -> String {
    use alloy::sol_types::{Revert, SolError};
    let raw = format!("0x{}", alloy::hex::encode(d));
    if let Ok(r) = Revert::abi_decode(d) {
        return format!("{raw} = Error(\"{}\")", r.reason);
    }
    let decoded = orbit_mcp::chain::taxonomy::decode_revert(d);
    format!(
        "{raw} = {} ({}{})",
        decoded.code,
        decoded.explanation,
        if decoded.known {
            ""
        } else {
            "; not in the error table"
        }
    )
}

/// `evm_snapshot`, for cases that must each start from the same state.
pub(crate) async fn snapshot(reader: &RootProvider) -> U256 {
    reader
        .raw_request::<_, U256>("evm_snapshot".into(), ())
        .await
        .expect("evm_snapshot")
}

pub(crate) async fn revert_to(reader: &RootProvider, id: U256) {
    let ok = reader
        .raw_request::<_, bool>("evm_revert".into(), (id,))
        .await
        .expect("evm_revert");
    assert!(ok, "evm_revert({id})");
}
