//! The `ModuleFactory` binding and deterministic address prediction.
//!
//! Read-only: nothing here deploys anything. Given an implementation and a salt, it predicts the
//! module address, so callers can check the chain for a module before creating one.
//!
//! The ABI is taken from the contract source (`IModuleFactory.sol`), not from probing the deployed
//! contract: a revert is not proof that a function does not exist, and wrong calldata deploys a
//! module nobody controls.
//!
//! The implementation is read from the registry (`moduleImplementation()`) at prediction time and
//! is deliberately not a constant, so a repointed registry cannot leave a stale prediction.
//!
//! Salt namespaces differ between the two entry points:
//!
//! * `createModule` clones under the salt as passed: one global namespace.
//! * `createModuleFree` clones under `keccak256(abi.encode(msg.sender, salt))`: a namespace per
//!   caller.
//!
//! `Clones.cloneDeterministic` reverts on a salt already used by that deployer rather than
//! returning the existing address, so callers predict and check for code before creating.

use alloy::primitives::{Address, B256, keccak256};
use alloy::sol;
use alloy::sol_types::SolValue;

sol! {
    /// The `ModuleFactory` surface, transcribed from `IModuleFactory.sol`.
    ///
    /// `createModule` is `restricted` (AccessManager-gated) and `createModuleFree` requires
    /// `freeDeployment` to be enabled. Both are declared so the binding matches the contract.
    #[sol(rpc)]
    interface IModuleFactory {
        function isMakinaXModule(address module) external view returns (bool);
        function defaultProvider() external view returns (address);
        function defaultSwapFeeRate() external view returns (uint256);
        function freeDeployment() external view returns (bool);
        function registry() external view returns (address);

        function createModule(
            MakinaXModuleInitParams calldata params,
            MakinaXModuleServiceParams calldata serviceParams,
            bytes32 salt,
            bytes32 referralKey
        ) external returns (address);

        function createModuleFree(
            MakinaXModuleInitParams calldata params,
            bytes32 salt,
            bytes32 referralKey
        ) external returns (address);

        event MakinaXModuleCreated(address indexed module, address indexed implementation, bytes32 indexed referralKey);
    }

    /// `IMakinaXModule.MakinaXModuleInitParams`. Field order matches the
    /// struct exactly; both structs are statically sized, so they are inlined
    /// in calldata rather than referenced by offset.
    struct MakinaXModuleInitParams {
        address safe;
        uint8 initialOperatingMode;
        bytes32 initialAllowedInstrRoot;
        uint256 initialMaxPositionIncreaseLossBps;
        uint256 initialMaxPositionDecreaseLossBps;
        uint256 initialInstrCooldownDuration;
        uint256 initialMaxSwapLossBps;
        uint256 initialSwapCooldownDuration;
    }

    /// `IMakinaXModule.MakinaXModuleServiceParams`.
    struct MakinaXModuleServiceParams {
        address initialProvider;
        uint256 initialSwapFeeRate;
    }

    /// `IOrbitProvider`, the parts Orbit reads or calls, plus its errors.
    ///
    /// Its `createModuleFree` takes no `referralKey` (the contract supplies Orbit's own key), so its
    /// selector differs from the factory's; see [`ORBIT_PROVIDER_CREATE_MODULE_FREE_SELECTOR`].
    #[sol(rpc)]
    interface IOrbitProvider {
        function createModuleFree(
            MakinaXModuleInitParams calldata params,
            bytes32 salt
        ) external returns (address module);
        function predict(address safe, bytes32 salt) external view returns (address);
        function FACTORY() external view returns (address);
        function FEE_FREE() external view returns (uint256);
        function isOrbitModule(address module) external view returns (bool);
        error NotSafe();
        error NotAdmin();
        error NotOrbitModule(address module);
        error ZeroProvider();
        error SameProvider();
    }
}

/// The Makina factory's `createModuleFree` signature (selector `0x46b4265c`, with Orbit's
/// `referralKey` as the third argument).
pub const MAKINA_CREATE_MODULE_FREE_SIG: &str = "createModuleFree((address,uint8,bytes32,uint256,uint256,uint256,uint256,uint256),bytes32,bytes32)";

/// OrbitProvider's `createModuleFree` signature: the factory's minus the
/// `referralKey`.
pub const ORBIT_PROVIDER_CREATE_MODULE_FREE_SIG: &str =
    "createModuleFree((address,uint8,bytes32,uint256,uint256,uint256,uint256,uint256),bytes32)";

/// OrbitProvider's `createModuleFree` selector, computed from the `sol!` binding (and pinned by a
/// test to `keccak256` of [`ORBIT_PROVIDER_CREATE_MODULE_FREE_SIG`]), never typed in by hand.
pub const ORBIT_PROVIDER_CREATE_MODULE_FREE_SELECTOR: [u8; 4] =
    <IOrbitProvider::createModuleFreeCall as alloy::sol_types::SolCall>::SELECTOR;

/// The owner-batch signature of a source's `createModuleFree`.
pub fn create_module_free_sig(source: &ModuleSource) -> &'static str {
    match source {
        ModuleSource::MakinaFactory { .. } => MAKINA_CREATE_MODULE_FREE_SIG,
        ModuleSource::OrbitProvider { .. } => ORBIT_PROVIDER_CREATE_MODULE_FREE_SIG,
    }
}

/// Whether an owner-batch signature is a module creation from either source.
pub fn is_create_module_free_sig(sig: &str) -> bool {
    sig == MAKINA_CREATE_MODULE_FREE_SIG || sig == ORBIT_PROVIDER_CREATE_MODULE_FREE_SIG
}

sol! {
    /// OpenZeppelin `AccessManaged.authority()`: the factory's AccessManager.
    #[sol(rpc)]
    interface IAccessManaged {
        function authority() external view returns (address);
    }

    /// OpenZeppelin `AccessManager.canCall`.
    #[sol(rpc)]
    interface IAccessManager {
        function canCall(address caller, address target, bytes4 selector)
            external view returns (bool immediate, uint32 delay);
    }
}

sol! {
    /// The registry's module-implementation getter.
    ///
    /// Separate from `IBridgeEncoderRegistry` in `chain/module.rs`, which names the bridge surface;
    /// both point at the same contract.
    #[sol(rpc)]
    interface IModuleImplementationRegistry {
        function moduleImplementation() external view returns (address);
    }
}

/// New Orbit deployments start WALLED in the factory initialization itself. A zero permission root
/// is intentional until the Safe owners execute their batch.
pub const REQUIRED_INITIAL_MODE: u8 = 2;
pub const WALLED_RECEIPT_KEY: &str = "required_operating_mode";
pub fn walled_init(safe: Address) -> MakinaXModuleInitParams {
    MakinaXModuleInitParams {
        safe,
        initialOperatingMode: REQUIRED_INITIAL_MODE,
        initialAllowedInstrRoot: B256::ZERO,
        initialMaxPositionIncreaseLossBps: Default::default(),
        initialMaxPositionDecreaseLossBps: Default::default(),
        initialInstrCooldownDuration: Default::default(),
        initialMaxSwapLossBps: Default::default(),
        initialSwapCooldownDuration: Default::default(),
    }
}
pub async fn verify_walled(
    provider: &crate::chain::provider::RootProvider,
    module: Address,
) -> Result<(), String> {
    check_walled(provider, module).await.map_err(|(why, _)| why)
}

/// [`verify_walled`] with whether the failure was only an unreadable mode
/// (`true`: a read to retry) rather than a module in another mode.
pub async fn check_walled(
    provider: &crate::chain::provider::RootProvider,
    module: Address,
) -> Result<(), (String, bool)> {
    match crate::chain::module::IMakinaXModule::new(module, provider)
        .operatingMode()
        .call()
        .await
    {
        Ok(REQUIRED_INITIAL_MODE) => Ok(()),
        Ok(mode) => Err((
            format!(
                "Module {module} has operatingMode {mode}; this deployment requires WALLED (2). Setup is stopped. No automatic mode change or redeployment is performed."
            ),
            false,
        )),
        Err(_) => Err((
            format!(
                "Cannot verify operatingMode for module {module}; WALLED (2) is required. Setup remains unconfirmed."
            ),
            true,
        )),
    }
}

/// The `ModuleFactory` on Base 8453. A proxy: its logic contract is a third address, neither this
/// nor `registry.moduleImplementation()`.
pub const BASE_MODULE_FACTORY: Address =
    alloy::primitives::address!("6d4131Ca2c0417D29760D2e860dE62D432C3F5eB");

/// The `ModuleFactory` on Ethereum 1.
///
/// The same address as Base, kept as a separate constant because the equality is a measured
/// observation, not a rule for filling in other chains. `tests/module_factory_guard.rs` re-checks
/// it against both chains.
pub const ETHEREUM_MODULE_FACTORY: Address =
    alloy::primitives::address!("6d4131Ca2c0417D29760D2e860dE62D432C3F5eB");

/// The chains where a factory has been measured, and where. One table, so
/// `measured_factory_for_chain` and the live guard cannot drift.
pub const MEASURED_FACTORIES: &[(u64, Address)] = &[
    (1, ETHEREUM_MODULE_FACTORY),
    (8453, BASE_MODULE_FACTORY),
    // The `freeDeployment` flag is mutable: read the execution RPC before creating a Safe.
    (
        999,
        alloy::primitives::address!("6d4131Ca2c0417D29760D2e860dE62D432C3F5eB"),
    ),
];

/// The factory for a chain, or `None` where none has been measured.
///
/// The table records what has been measured, not every chain that has a factory: a caller that
/// gets `None` must report that it could not check, never that the answer was no.
pub fn measured_factory_for_chain(chain_id: u64) -> Option<Address> {
    MEASURED_FACTORIES
        .iter()
        .find(|(id, _)| *id == chain_id)
        .map(|(_, addr)| *addr)
}

/// Refuse before any Safe broadcast when Orbit has no measured factory.
/// `None` from [`measured_factory_for_chain`] is "not measured", not "no factory".
pub fn refuse_unmeasured_factory(chain_id: u64) -> Result<(), String> {
    if measured_factory_for_chain(chain_id).is_some() {
        Ok(())
    } else {
        Err(format!(
            "no module factory has been measured on chain {chain_id} — Orbit will not deploy \
             a Safe it cannot finish wiring. None means not measured, not that no factory exists \
             in the world"
        ))
    }
}

/// Makina's current `ModuleFactory`, the same 1059-byte proxy on Base, Ethereum and HyperEVM. Its
/// registry is `0x2967EF24…b447`, not the legacy factory's, so its modules clone a different
/// implementation. `OrbitProvider` deploys through it with `createModule` (AccessManager role 2),
/// under the per-Safe salt rule `keccak256(abi.encode(safe, salt))`.
pub const MAKINA_FACTORY_V2: Address =
    alloy::primitives::address!("DB2999734138c9a461d70Aa2FC5a20191a5CdeDA");

/// Every factory whose `isMakinaXModule` record Orbit accepts as "a genuine
/// module": the legacy factory every existing Safe's module came from, and
/// [`MAKINA_FACTORY_V2`]. Recognising a module is not choosing where new ones
/// are made — that is [`ModuleSource`].
pub const KNOWN_MODULE_FACTORIES: &[Address] = &[BASE_MODULE_FACTORY, MAKINA_FACTORY_V2];

/// The deployed `OrbitProvider` per chain. A network that asks for `orbit_provider` by name
/// refuses at load without a row rather than falling back to Makina's factory.
///
/// A chain with a row here and in [`ORBIT_PROVIDER_CODE_HASHES`] creates new modules through the
/// provider by default ([`orbit_provider_source_for_chain`]).
pub const ORBIT_PROVIDERS: &[(u64, Address)] = &[
    (1, ORBIT_PROVIDER),
    (8453, ORBIT_PROVIDER),
    (999, ORBIT_PROVIDER),
];

/// The deployed `OrbitProvider`, the same address on 1, 8453 and 999.
pub const ORBIT_PROVIDER: Address =
    alloy::primitives::address!("DC9B4F1bd77eFe78B985d4Dcfb8B30f5674bFFDe");

/// The pinned runtime code hash (`keccak256(eth_getCode)`) of the `OrbitProvider` per chain. The
/// route opens only when the code at the provider hashes to its chain's row; a chain without a row
/// is closed.
pub const ORBIT_PROVIDER_CODE_HASHES: &[(u64, B256)] = &[
    (1, ORBIT_PROVIDER_CODE_HASH),
    (8453, ORBIT_PROVIDER_CODE_HASH),
    (999, ORBIT_PROVIDER_CODE_HASH),
];

/// The deployed `OrbitProvider`'s runtime code hash, the same on 1, 8453 and
/// 999.
pub const ORBIT_PROVIDER_CODE_HASH: B256 =
    alloy::primitives::b256!("3b04d6a86117197d8967b14a5194f8ea3891f170107f2d376b0380c86159ca25");

/// The pinned `OrbitProvider` runtime code hash for a chain.
pub fn orbit_provider_code_hash_for_chain(chain_id: u64) -> Option<B256> {
    ORBIT_PROVIDER_CODE_HASHES
        .iter()
        .find(|(id, _)| *id == chain_id)
        .map(|(_, hash)| *hash)
}

/// The recorded `OrbitProvider` for a chain, if one has been deployed.
pub fn orbit_provider_for_chain(chain_id: u64) -> Option<Address> {
    ORBIT_PROVIDERS
        .iter()
        .find(|(id, _)| *id == chain_id)
        .map(|(_, addr)| *addr)
}

/// The provider source for a chain that has both a recorded provider and a pinned code hash.
pub fn orbit_provider_source_for_chain(chain_id: u64) -> Option<ModuleSource> {
    let provider = orbit_provider_for_chain(chain_id)?;
    orbit_provider_code_hash_for_chain(chain_id)?;
    Some(ModuleSource::OrbitProvider {
        provider,
        factory: MAKINA_FACTORY_V2,
    })
}

/// What the `[modules] source` setting names. `orbit_provider` is the default: with the setting
/// absent, a chain with a recorded provider and a pinned code hash creates new modules through
/// the provider, and every other chain through Makina's factory. `makina` keeps every chain on
/// Makina's factory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleSourceSetting {
    Makina,
    #[default]
    OrbitProvider,
}

/// Where a chain's NEW modules come from. Fixed per Safe once its module is
/// created (the module receipt records it); a chain's current source only
/// decides modules that do not exist yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleSource {
    /// The Safe calls the legacy factory's `createModuleFree`; the factory is both the call target
    /// and the CREATE2 deployer.
    MakinaFactory { factory: Address },
    /// The Safe calls `provider.createModuleFree(params, salt)` (no `referralKey`, so a different
    /// selector from the factory's); the provider deploys through `factory`
    /// ([`MAKINA_FACTORY_V2`]), which is the CREATE2 deployer.
    OrbitProvider { provider: Address, factory: Address },
}

/// The receipt / setting spelling of [`ModuleSource::MakinaFactory`].
pub const SOURCE_MAKINA: &str = "makina";
/// The receipt / setting spelling of [`ModuleSource::OrbitProvider`].
pub const SOURCE_ORBIT_PROVIDER: &str = "orbit_provider";

impl ModuleSource {
    /// The address the Safe's creation call is sent to.
    pub fn call_target(&self) -> Address {
        match self {
            ModuleSource::MakinaFactory { factory } => *factory,
            ModuleSource::OrbitProvider { provider, .. } => *provider,
        }
    }

    /// The CREATE2 deployer, whose registry names the clone target.
    pub fn prediction_factory(&self) -> Address {
        match self {
            ModuleSource::MakinaFactory { factory } => *factory,
            ModuleSource::OrbitProvider { factory, .. } => *factory,
        }
    }

    /// The `provider()` a module from this source must report, where the
    /// source pins one.
    pub fn expected_provider(&self) -> Option<Address> {
        match self {
            ModuleSource::MakinaFactory { .. } => None,
            ModuleSource::OrbitProvider { provider, .. } => Some(*provider),
        }
    }

    /// [`SOURCE_MAKINA`] or [`SOURCE_ORBIT_PROVIDER`].
    pub fn kind(&self) -> &'static str {
        match self {
            ModuleSource::MakinaFactory { .. } => SOURCE_MAKINA,
            ModuleSource::OrbitProvider { .. } => SOURCE_ORBIT_PROVIDER,
        }
    }

    /// The measured legacy factory as a chain's source.
    pub fn makina_for_chain(chain_id: u64) -> Option<Self> {
        measured_factory_for_chain(chain_id).map(|factory| ModuleSource::MakinaFactory { factory })
    }
}

/// Resolve one chain's setting into a source, or refuse. Never falls back:
/// `orbit_provider` without a recorded provider is an error, not Makina.
///
/// `provider_override` is for development forks only (a provider deployed on
/// the fork): it is refused unless `dev_mode` is on and the setting is
/// `orbit_provider`.
pub fn resolve_module_source(
    chain_id: u64,
    setting: ModuleSourceSetting,
    provider_override: Option<Address>,
    dev_mode: bool,
) -> Result<ModuleSource, String> {
    match (setting, provider_override) {
        (ModuleSourceSetting::Makina, Some(_)) => Err(format!(
            "modules: a provider override is set for chain {chain_id}, but its source is \
             makina; the override only applies to source = \"orbit_provider\""
        )),
        (ModuleSourceSetting::Makina, None) => ModuleSource::makina_for_chain(chain_id)
            .ok_or_else(|| format!("no module factory has been measured on chain {chain_id}")),
        (ModuleSourceSetting::OrbitProvider, Some(_)) if !dev_mode => Err(format!(
            "modules: the provider override for chain {chain_id} is for development forks \
             only; set mcp.dev_mode = true, or remove it"
        )),
        (ModuleSourceSetting::OrbitProvider, Some(provider)) => Ok(ModuleSource::OrbitProvider {
            provider,
            factory: MAKINA_FACTORY_V2,
        }),
        (ModuleSourceSetting::OrbitProvider, None) => orbit_provider_for_chain(chain_id)
            .map(|provider| ModuleSource::OrbitProvider {
                provider,
                factory: MAKINA_FACTORY_V2,
            })
            .ok_or_else(|| {
                format!(
                    "modules: source = \"orbit_provider\" for chain {chain_id}, but Orbit's \
                     module provider isn't available on that chain. Orbit does not fall back to \
                     Makina's factory for a network that asks for the provider; set source = \
                     \"makina\" for that network, or remove its source line"
                )
            }),
    }
}

/// The module sources a config resolves to, by chain id: the global `[modules] source`, and every
/// chain resolved explicitly. A chain with no entry follows the global setting: under
/// `orbit_provider` (the default) the provider where one is recorded and pinned and otherwise the
/// Makina factory; under `makina` the measured Makina factory. Only a network that asks for the
/// provider by name refuses without one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleSources {
    pub global: ModuleSourceSetting,
    pub per_chain: std::collections::BTreeMap<u64, ModuleSource>,
}

impl ModuleSources {
    /// The default: the global `orbit_provider` rule, nothing resolved.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The source for NEW modules on `chain_id`, or `None` where none can be
    /// named (no measured factory; or `orbit_provider` with no provider).
    pub fn source_for(&self, chain_id: u64) -> Option<ModuleSource> {
        if let Some(source) = self.per_chain.get(&chain_id) {
            return Some(*source);
        }
        match self.global {
            ModuleSourceSetting::Makina => ModuleSource::makina_for_chain(chain_id),
            // The provider where it is recorded and pinned, otherwise Makina's factory.
            ModuleSourceSetting::OrbitProvider => orbit_provider_source_for_chain(chain_id)
                .or_else(|| ModuleSource::makina_for_chain(chain_id)),
        }
    }
}

/// The sources the running Orbit committed to (boot, a committed reload, a one-shot CLI run);
/// never swapped by a comparison-only or failed load. Before any commit: the default setting.
static ACTIVE_SOURCES: std::sync::RwLock<ModuleSources> = std::sync::RwLock::new(ModuleSources {
    global: ModuleSourceSetting::OrbitProvider,
    per_chain: std::collections::BTreeMap::new(),
});

/// Replace the committed sources (see [`ACTIVE_SOURCES`]).
pub fn install_module_sources(sources: ModuleSources) {
    let mut active = ACTIVE_SOURCES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *active = sources;
}

/// The chain's current source for NEW modules ([`ModuleSources::source_for`]
/// of the committed sources). `None` where none can be named.
pub fn module_source_for_chain(chain_id: u64) -> Option<ModuleSource> {
    #[cfg(test)]
    if let Some(sources) = TEST_SOURCES.with(|s| s.borrow().clone()) {
        return sources.source_for(chain_id);
    }
    ACTIVE_SOURCES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .source_for(chain_id)
}

#[cfg(test)]
thread_local! {
    /// Test seam: the sources this test's thread resolves from, instead of the committed ones
    /// (which are process-wide and shared by every test).
    static TEST_SOURCES: std::cell::RefCell<Option<ModuleSources>> =
        const { std::cell::RefCell::new(None) };
}

/// Test seam: on this thread, every chain's source is `source = "makina"`.
#[cfg(test)]
pub(crate) fn use_makina_sources_on_this_thread() {
    TEST_SOURCES.with(|s| {
        *s.borrow_mut() = Some(ModuleSources {
            global: ModuleSourceSetting::Makina,
            per_chain: std::collections::BTreeMap::new(),
        });
    });
}

/// The EIP-1167 minimal-proxy creation code OpenZeppelin's `Clones` deploys, with the
/// implementation spliced into the middle. Written out because it is the preimage hashed into
/// CREATE2.
fn clone_init_code(implementation: Address) -> Vec<u8> {
    let mut code = Vec::with_capacity(55);
    code.extend_from_slice(&alloy::hex!("3d602d80600a3d3981f3363d3d373d3d3d363d73"));
    code.extend_from_slice(implementation.as_slice());
    code.extend_from_slice(&alloy::hex!("5af43d82803e903d91602b57fd5bf3"));
    code
}

/// Where `Clones.cloneDeterministic(implementation, salt)` will put the clone
/// when `factory` is the deployer.
///
/// `salt` is the salt as the clone sees it: the caller's salt for `createModule`,
/// [`free_deployment_salt`] of it for `createModuleFree`.
pub fn predict_module_address(implementation: Address, salt: B256, factory: Address) -> Address {
    factory.create2(salt, keccak256(clone_init_code(implementation)))
}

/// The salt `createModuleFree` actually clones under:
/// `keccak256(abi.encode(msg.sender, salt))`.
///
/// This namespacing is why the free path cannot collide between callers and
/// the restricted path can.
pub fn free_deployment_salt(sender: Address, salt: B256) -> B256 {
    keccak256((sender, salt).abi_encode())
}

/// Where `safe`'s module for `salt` lands under `source`: the free-path salt rule
/// (`keccak256(abi.encode(safe, salt))`) with the source's prediction factory as CREATE2 deployer.
/// Both sources use that rule; the provider's `predict` is the on-chain cross-check.
pub fn predict_module_for(
    source: &ModuleSource,
    implementation: Address,
    safe: Address,
    salt: B256,
) -> Address {
    predict_module_address(
        implementation,
        free_deployment_salt(safe, salt),
        source.prediction_factory(),
    )
}

/// The user-facing refusal when Makina repointed its module implementation after a setup batch
/// was planned.
pub const MODULE_UPDATED: &str = "Makina updated its module; prepare setup again";

/// The creation re-predicted now must still land on the planned address.
pub fn creation_lands_where_planned(now: Address, planned: Address) -> Result<(), String> {
    if now == planned {
        Ok(())
    } else {
        Err(MODULE_UPDATED.to_string())
    }
}

/// What the chain holds at one candidate module address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaltSlot {
    /// No code: the module can be created here.
    Empty,
    /// The module this Safe's own receipt names, at exactly this address,
    /// source and salt: reuse it. Never decided by on-chain reads.
    ThisSafes,
    /// Any other code (a squat, or another Safe's module): try the next salt.
    Occupied,
}

/// How many salts [`choose_module_salt`] tries: 0 through 7.
pub const MODULE_SALT_TRIES: u8 = 8;

/// The salt numbered `n`, as a `bytes32` (`0x00…0n`).
pub fn module_salt(n: u8) -> B256 {
    B256::with_last_byte(n)
}

/// The refusal when every tried address was taken, with how many and who can resolve it.
pub fn module_salts_exhausted(taken: usize) -> String {
    format!(
        "{taken} of this wallet's {MODULE_SALT_TRIES} possible module addresses are already taken \
         by contracts that aren't its module, so Orbit can't create one. Only someone Makina \
         allows to create modules can take these addresses; Makina needs to look into it"
    )
}

/// Picks the salt from the slots read in order from salt 0: the first empty slot is used, the
/// Safe's own module is adopted, any other code moves on. A slot that could not be read stops the
/// search (`Err`), since an unanswered read is not "occupied". All [`MODULE_SALT_TRIES`] occupied
/// refuses. `Ok((n, adopt))`; `Err(None)` means the caller must read the next slot.
pub fn choose_module_salt(
    slots: &[Result<SaltSlot, String>],
) -> Result<(u8, bool), Option<String>> {
    for (n, slot) in slots.iter().enumerate() {
        match slot {
            Ok(SaltSlot::Empty) => return Ok((n as u8, false)),
            Ok(SaltSlot::ThisSafes) => return Ok((n as u8, true)),
            Ok(SaltSlot::Occupied) => continue,
            Err(why) => return Err(Some(why.clone())),
        }
    }
    if slots.len() >= MODULE_SALT_TRIES as usize {
        Err(Some(module_salts_exhausted(slots.len())))
    } else {
        Err(None)
    }
}

/// Whether `module` is a genuine module of `safe` from `source`. For the OrbitProvider source:
/// `provider.isOrbitModule(module)` and `module.safe() == safe` (`provider()` alone is forgeable
/// through a direct role-2 `createModule`). For the Makina factory: that factory's
/// `isMakinaXModule(module)` and `module.safe() == safe`. An unanswered read is unknown (`Err`),
/// never genuine. Pure, over what was read.
pub fn genuine_module_verdict(
    owned: Result<bool, String>,
    module_safe: Result<Address, String>,
    safe: Address,
) -> Result<bool, String> {
    if !owned? {
        return Ok(false);
    }
    Ok(module_safe? == safe)
}

/// The reads behind [`genuine_module_verdict`].
pub async fn module_is_genuine(
    provider: &crate::chain::provider::RootProvider,
    module: Address,
    safe: Address,
    source: &ModuleSource,
) -> Result<bool, String> {
    let owned = match *source {
        ModuleSource::OrbitProvider {
            provider: orbit, ..
        } => IOrbitProvider::new(orbit, provider)
            .isOrbitModule(module)
            .call()
            .await
            .map_err(|e| format!("the module provider did not answer isOrbitModule: {e}")),
        ModuleSource::MakinaFactory { factory } => IModuleFactory::new(factory, provider)
            .isMakinaXModule(module)
            .call()
            .await
            .map_err(|e| format!("{factory} did not answer isMakinaXModule: {e}")),
    };
    if !matches!(owned, Ok(true)) {
        return genuine_module_verdict(owned, Ok(Address::ZERO), safe);
    }
    let module_safe = crate::chain::module::IMakinaXModule::new(module, provider)
        .safe()
        .call()
        .await
        .map_err(|e| format!("the module did not answer safe(): {e}"));
    genuine_module_verdict(owned, module_safe, safe)
}

/// Whether Orbit can create a module right now, decided from what the chain answered.
///
/// Split from the read so the classification is testable without an RPC. "Could not ask" is not
/// "no", so there are three answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreationRoute {
    /// `createModuleFree` is open: the permissionless path, and the only one Orbit can drive
    /// without Makina authorising its caller.
    Free,
    /// `freeDeployment` is off, so the only entry point is `createModule`, which is `restricted`
    /// (AccessManager-gated to callers that do not include Orbit). Reachable again whenever
    /// `setFreeDeployment` is flipped back.
    Restricted,
    /// The question was not answered. Carries why, and never emits a call.
    Unasked(String),
    /// The source is Orbit's module provider and it can't create a module yet. Carries the
    /// user-facing reason (e.g. [`PROVIDER_NOT_AUTHORISED`]). Closed, like `Restricted`.
    ProviderClosed(String),
}

/// `ModuleFactory.createModule`'s selector, the role-2 call the provider makes.
pub const CREATE_MODULE_SELECTOR: [u8; 4] = alloy::hex!("4787a794");

/// User-facing: the provider is in place but Makina hasn't granted it the factory role.
pub const PROVIDER_NOT_AUTHORISED: &str = "Makina has not authorised Orbit's module provider yet";
/// User-facing: no provider contract at the recorded address.
pub const PROVIDER_NOT_ON_NETWORK: &str =
    "Orbit's module provider isn't available on this network yet";
/// User-facing: the code at the provider isn't the pinned build.
pub const PROVIDER_NOT_PINNED: &str =
    "Orbit's module provider on this network isn't the one Orbit was built for";
/// User-facing: the provider deploys through another factory.
pub const PROVIDER_WRONG_FACTORY: &str =
    "Orbit's module provider on this network doesn't use Makina's module factory";

/// What the person can do about a provider route closed for `why`.
pub fn provider_closed_next_step(why: &str) -> &'static str {
    if why == PROVIDER_NOT_AUTHORISED {
        "There is nothing to change on your side; try again later."
    } else {
        "Update Orbit, then try again."
    }
}

/// User-facing: the provider couldn't be checked, so nothing was created. A wait, never a refusal
/// and never a reason to create the module another way.
pub const PROVIDER_UNCHECKED: &str = "Orbit couldn't check this network just now, so nothing was created. Nothing is wrong with your wallet; try again in a moment.";

/// The OrbitProvider route, from the facts that decide it: the provider has code, that code
/// hashes to the chain's pinned hash (`pinned`; no pin is closed), its `FACTORY()` is
/// [`MAKINA_FACTORY_V2`], and the factory's AccessManager answers
/// `canCall(provider, factory, createModule)` with `(true, 0)`. `code_hash` is `Ok(None)` for no
/// code. A read that didn't answer is `Unasked`: never open, and never "closed for good".
pub fn provider_route(
    code_hash: Result<Option<B256>, String>,
    pinned: Option<B256>,
    factory: Result<Address, String>,
    can_call: Result<(bool, u32), String>,
) -> CreationRoute {
    let unasked = |why: String| {
        CreationRoute::Unasked(format!(
            "Orbit's module provider could not be checked: {why}. Whether a module can be \
             created is therefore unknown — not no"
        ))
    };
    match code_hash {
        Err(why) => return unasked(why),
        Ok(None) => return CreationRoute::ProviderClosed(PROVIDER_NOT_ON_NETWORK.into()),
        Ok(Some(hash)) if Some(hash) != pinned => {
            return CreationRoute::ProviderClosed(PROVIDER_NOT_PINNED.into());
        }
        Ok(Some(_)) => {}
    }
    match factory {
        Err(why) => return unasked(why),
        Ok(f) if f != MAKINA_FACTORY_V2 => {
            return CreationRoute::ProviderClosed(PROVIDER_WRONG_FACTORY.into());
        }
        Ok(_) => {}
    }
    match can_call {
        Err(why) => unasked(why),
        Ok((true, 0)) => CreationRoute::Free,
        Ok(_) => CreationRoute::ProviderClosed(PROVIDER_NOT_AUTHORISED.into()),
    }
}

impl CreationRoute {
    /// True only for a route Orbit can drive. A batch emitter must gate on this rather than on
    /// `!= Restricted`, or `Unasked` becomes a creation call.
    pub fn is_open(&self) -> bool {
        matches!(self, CreationRoute::Free)
    }
}

/// Classify the creation route from the two facts that decide it.
///
/// `free_deployment` is `Err` when the call did not answer, which must not be read as `false`.
pub fn creation_route(
    factory: Option<Address>,
    free_deployment: Result<bool, String>,
) -> CreationRoute {
    match (factory, free_deployment) {
        (None, _) => CreationRoute::Unasked(
            "no ModuleFactory address has been measured for this chain, so whether a module \
             can be created here is unknown — not no"
                .into(),
        ),
        (Some(_), Err(e)) => CreationRoute::Unasked(format!(
            "the factory did not answer freeDeployment(): {e}. Whether a module can be created \
             is therefore unknown — not no"
        )),
        (Some(_), Ok(true)) => CreationRoute::Free,
        (Some(_), Ok(false)) => CreationRoute::Restricted,
    }
}

/// Ask the chain which creation route is open.
///
/// The transport half of [`creation_route`]: a call that does not answer becomes `Err`, never
/// `false`.
pub async fn read_creation_route(
    provider: &crate::chain::provider::RootProvider,
    chain_id: u64,
) -> CreationRoute {
    let Some(source) = module_source_for_chain(chain_id) else {
        return creation_route(None, Ok(false));
    };
    read_creation_route_for(provider, chain_id, &source, None).await
}

/// [`read_creation_route`] for a given source (a Safe's recorded one), at `block` when given.
/// `chain_id` picks the provider's pinned code hash.
pub async fn read_creation_route_for(
    provider: &crate::chain::provider::RootProvider,
    chain_id: u64,
    source: &ModuleSource,
    block: Option<u64>,
) -> CreationRoute {
    use alloy::providers::Provider as _;
    let at = |b: Option<u64>| {
        b.map(alloy::eips::BlockId::from)
            .unwrap_or(alloy::eips::BlockId::latest())
    };
    match *source {
        ModuleSource::MakinaFactory { factory } => {
            let answer = IModuleFactory::new(factory, provider)
                .freeDeployment()
                .block(at(block))
                .call()
                .await
                .map_err(|e| e.to_string());
            creation_route(Some(factory), answer)
        }
        ModuleSource::OrbitProvider {
            provider: orbit_provider,
            factory,
        } => {
            let pinned = orbit_provider_code_hash_for_chain(chain_id);
            let code_hash = provider
                .get_code_at(orbit_provider)
                .block_id(at(block))
                .await
                .map(|code| (!code.is_empty()).then(|| alloy::primitives::keccak256(&code)))
                .map_err(|e| format!("could not read code at {orbit_provider}: {e}"));
            if !matches!(code_hash, Ok(Some(h)) if Some(h) == pinned) {
                return provider_route(code_hash, pinned, Ok(factory), Ok((false, 0)));
            }
            let pointed = IOrbitProvider::new(orbit_provider, provider)
                .FACTORY()
                .block(at(block))
                .call()
                .await
                .map_err(|e| format!("the provider did not answer FACTORY(): {e}"));
            if pointed.as_ref().is_ok_and(|f| *f != factory) || pointed.is_err() {
                return provider_route(code_hash, pinned, pointed, Ok((false, 0)));
            }
            let can_call = async {
                let manager = IAccessManaged::new(factory, provider)
                    .authority()
                    .block(at(block))
                    .call()
                    .await
                    .map_err(|e| format!("the factory did not answer authority(): {e}"))?;
                let answer = IAccessManager::new(manager, provider)
                    .canCall(orbit_provider, factory, CREATE_MODULE_SELECTOR.into())
                    .block(at(block))
                    .call()
                    .await
                    .map_err(|e| format!("the AccessManager did not answer canCall(): {e}"))?;
                Ok::<_, String>((answer.immediate, answer.delay))
            }
            .await;
            provider_route(code_hash, pinned, pointed, can_call)
        }
    }
}

#[cfg(test)]
mod which_route_is_open {
    use super::{BASE_MODULE_FACTORY, CreationRoute, creation_route};

    /// An unreachable factory is `Unasked`, not a refusal; the type keeps the two apart.
    #[test]
    fn a_question_that_could_not_be_asked_is_not_a_no() {
        let unreachable =
            creation_route(Some(BASE_MODULE_FACTORY), Err("connection refused".into()));
        assert!(
            matches!(unreachable, CreationRoute::Unasked(_)),
            "an unanswered freeDeployment() was classified as {unreachable:?}"
        );
        assert_ne!(unreachable, CreationRoute::Restricted);

        let unmeasured_chain = creation_route(None, Ok(true));
        assert!(
            matches!(unmeasured_chain, CreationRoute::Unasked(_)),
            "a chain with no measured factory was classified as {unmeasured_chain:?} — \
             `freeDeployment` cannot be true for a factory we cannot name"
        );
    }

    /// `is_open` is what an emitter gates on. An exhaustive match, so a new variant must decide it.
    #[test]
    fn only_the_free_route_is_open_and_a_new_variant_must_choose() {
        for route in [
            CreationRoute::Free,
            CreationRoute::Restricted,
            CreationRoute::Unasked("x".into()),
            CreationRoute::ProviderClosed("x".into()),
        ] {
            let expected = match route {
                CreationRoute::Free => true,
                CreationRoute::Restricted => false,
                CreationRoute::Unasked(_) => false,
                CreationRoute::ProviderClosed(_) => false,
            };
            assert_eq!(route.is_open(), expected, "{route:?}");
        }
    }

    /// Both sides of the transition, as pure classification.
    #[test]
    fn free_deployment_off_is_the_restricted_route() {
        assert_eq!(
            creation_route(Some(BASE_MODULE_FACTORY), Ok(false)),
            CreationRoute::Restricted
        );
        assert_eq!(
            creation_route(Some(BASE_MODULE_FACTORY), Ok(true)),
            CreationRoute::Free
        );
    }
}

#[cfg(test)]
mod the_route_read_from_the_live_chain {
    /// Reads Base. `--ignored`, like the rest of the live lane.
    ///
    /// Asserts the transport produces a determinate answer, then reports it; the value itself is
    /// not asserted.
    #[tokio::test]
    #[ignore = "live chain read"]
    async fn base_answers_which_route_is_open() {
        use alloy::providers::{Provider as _, ProviderBuilder};
        let provider = ProviderBuilder::new()
            .connect_http("https://base-rpc.publicnode.com".parse().expect("url"))
            .erased();
        let route = super::read_creation_route(&provider, 8453).await;
        assert!(
            !matches!(route, super::CreationRoute::Unasked(_)),
            "the factory did not answer, so Orbit cannot say anything about creation: {route:?}"
        );
        println!(
            "Base 8453 creation route: {route:?} (is_open = {})",
            route.is_open()
        );
    }
}

#[cfg(test)]
mod u1_prediction_matches_the_chain {
    use super::*;
    use alloy::primitives::address;
    use std::str::FromStr;

    /// Base 8453. The factory is a proxy; its logic contract is not this
    /// address and is not needed to predict.
    const FACTORY: Address = address!("6d4131Ca2c0417D29760D2e860dE62D432C3F5eB");

    /// `registry.moduleImplementation()` as fixture data: every row below was created while the
    /// registry pointed here. Production reads it live.
    const IMPL_AT_CAPTURE: Address = address!("6c70b126aEd600254E0E23e44D59F0209A88216F");

    /// Every `MakinaXModuleCreated` event the factory has emitted on Base through block 49922580,
    /// with the salt decoded from each creating transaction's calldata. The module addresses are
    /// stored as keccak256 of their 20 bytes, so this file lists no wallet's module; the prediction
    /// is still checked against modules that exist, one by one.
    const CREATED: &[(&str, &str)] = &[
        // (salt as passed to createModule, keccak256 of the module address the chain produced)
        (
            "0x000000000000000000000000000000000000000000000000000000000005a31a",
            "0x6d03a5092a4aee8f5ebdaee0c88e273ee9c5349db2729ebaad71807919287b7e",
        ),
        (
            "0x000000000000000000000000000000000000000000000000000000000000a1e2",
            "0x560e9cc77409b844d385efa178098ac6374e2d82579ade331ffe56e924132c9a",
        ),
        (
            "0x0000000000000000000000000000000000000000000000000000000000000001",
            "0xbbad238d033d24613a9991ac6e7a56acb37637c431742db3633d3dabf46e98cf",
        ),
        (
            "0x0000000000000000000000220000000000000000000000000000000000000001",
            "0xf3e434323c1ee205cd14edf087f46ad724765ff6855da37f5722b4ff1740aa59",
        ),
        (
            "0x0000000000000000000000220055000000000000000000000000000000000001",
            "0x97856bc7e2a46bb04212cf6e280b531e82e17dd6a43d17e93c94f4099bfe6f45",
        ),
        (
            "0x0000000000000000000000220055000000770000000000000000000000000001",
            "0x2d67ed9e559dcda72c3795c325f14001bdf1e08bdad1a56aed0bb0cf91b0c523",
        ),
        (
            "0x0000000aa0000000000000220055000000770000000000000000000000000001",
            "0xa7e3ba60cfedc65819dfd93f502a6e46160b74dd46926c1c119a1ae1bacee9ee",
        ),
        (
            "0x000000000000000000000022005500000000000000000ee0000000ef00000001",
            "0x448e3f82486f7b8af3c011fcf93f7681ddc8edc22c656a3847aefa22e1993302",
        ),
        (
            "0x0000000aa0000000ab0000220055000000770000000000000000000000000001",
            "0xfa394d0663c219bd0fffe50e59746dad7eb374d058223e76eec9c639b891da7d",
        ),
        (
            "0x0000000000000000000000220055000000fe000000000ee0000000ef00000001",
            "0xcfdfef12251b5a36673cfb97506567950f4825e288bb57d8835eca22e7b16817",
        ),
        (
            "0x000000000000000000000022005500000ab0000000000ee00000000000000001",
            "0xfffa5e41ea668dd7c0bfb2edea079fb8a68fb14aad8cef57b88090603e821565",
        ),
        (
            "0x0000000aa0000000ab0000220055000000770000000000ac0000000000000001",
            "0xcf501240249baa25cda6916cbfa8ec812cd54e855dcae28326d039fcc95dfec5",
        ),
        (
            "0x0000000aa0000000ab0000220055cd0000770000000000000000000000000001",
            "0xd08789444157ce6ecfa0a3fcb575a6006da1d93d727b7adb6b0b3a772f89a1aa",
        ),
        (
            "0x000de00aa0000000ab0000220055cd0000770000000000000000000000000001",
            "0xed82922bf382474c76b2093cfce031c445ef018d5c9e4d69edc8641dbb4be06a",
        ),
        (
            "0x0000000aa0000000ab00002200550000007700000000000db000000000000001",
            "0x249647c679c03d5b68c3a4430b4b9a384c2b93652151352fd8dcac177a90aac6",
        ),
        (
            "0x0000000aa0000000ab00002200550000007700000000000db00000fd00000001",
            "0xcd378302f497ff3cf8910f88c10ec620854829d298a557ab7b80a50b00487636",
        ),
        (
            "0x0000000000000000000000220055000000000000000000000000df0000000001",
            "0xf2002112d6c5c066903204a94e59da782ac7e113c055a379e2604760e1e77d7a",
        ),
        (
            "0x12c66c32d34a85291ac705641fb4d8cdf784dd6f84ecec01170f8d0735d54a4a",
            "0x2da76cd6154e711b9093336cada54383a2eb9e0e9fdc89ea0b122daddd19e4d5",
        ),
    ];

    /// Every row is a module that exists on Base, with the salt its creating transaction carried.
    #[test]
    fn the_prediction_matches_every_module_this_factory_has_created() {
        for (salt, expected) in CREATED {
            let got = predict_module_address(
                IMPL_AT_CAPTURE,
                B256::from_str(salt).expect("fixture salt"),
                FACTORY,
            );
            assert_eq!(
                keccak256(got.as_slice()),
                B256::from_str(expected).expect("fixture hash"),
                "salt {salt} predicts {got}, which is not the module the chain created"
            );
        }
        assert_eq!(
            CREATED.len(),
            18,
            "the fixture is the whole population as of block 49922580 — if rows were dropped, \
             a prediction that only works for the easy salts would pass"
        );
    }

    /// Non-vacuity: the inputs move the answer, on each axis independently.
    #[test]
    fn every_input_moves_the_predicted_address() {
        let salt = B256::from_str(CREATED[0].0).unwrap();
        let base = predict_module_address(IMPL_AT_CAPTURE, salt, FACTORY);

        let other_salt = B256::from_str(CREATED[1].0).unwrap();
        assert_ne!(
            base,
            predict_module_address(IMPL_AT_CAPTURE, other_salt, FACTORY),
            "the salt must move the address"
        );
        assert_ne!(
            base,
            predict_module_address(
                address!("000000000000000000000000000000000000dEaD"),
                salt,
                FACTORY
            ),
            "the implementation must move the address — it is hashed into the init code, so a \
             registry pointed at a new implementation predicts somewhere new"
        );
        assert_ne!(
            base,
            predict_module_address(
                IMPL_AT_CAPTURE,
                salt,
                address!("000000000000000000000000000000000000dEaD")
            ),
            "the deploying factory must move the address"
        );
    }

    /// The free path clones under a salt the caller never wrote; the raw salt predicts an address
    /// that will never hold a module.
    #[test]
    fn the_free_path_namespaces_the_salt_by_sender() {
        let salt = B256::from_str(CREATED[0].0).unwrap();
        let alice = address!("00000000000000000000000000000000000A11CE");
        let bob = address!("0000000000000000000000000000000000000B0B");

        assert_ne!(
            free_deployment_salt(alice, salt),
            salt,
            "createModuleFree does not clone under the salt as passed"
        );
        assert_ne!(
            free_deployment_salt(alice, salt),
            free_deployment_salt(bob, salt),
            "the namespace is per-sender, which is why the free path cannot collide between \
             callers the way the restricted path can"
        );

        // Matches `keccak256(abi.encode(msg.sender, salt))`, checked against an independently
        // encoded preimage.
        let mut preimage = [0u8; 64];
        preimage[12..32].copy_from_slice(alice.as_slice());
        preimage[32..].copy_from_slice(salt.as_slice());
        assert_eq!(free_deployment_salt(alice, salt), keccak256(preimage));
    }

    /// The init code is a preimage, so its exact bytes are the answer.
    #[test]
    fn the_clone_init_code_is_the_eip1167_shape() {
        let code = clone_init_code(IMPL_AT_CAPTURE);
        assert_eq!(code.len(), 55, "10-byte deploy prelude + 45-byte runtime");
        assert_eq!(
            alloy::hex::encode(&code[20..40]),
            alloy::hex::encode(IMPL_AT_CAPTURE.as_slice()),
            "the implementation sits at offset 20"
        );
        // The runtime half is what a deployed clone's `eth_getCode` returns.
        assert_eq!(
            alloy::hex::encode(&code[10..]),
            format!(
                "363d3d373d3d3d363d73{}5af43d82803e903d91602b57fd5bf3",
                alloy::hex::encode(IMPL_AT_CAPTURE.as_slice())
            )
        );
    }
}

#[cfg(test)]
mod refuse_before_a_safe {
    use super::{measured_factory_for_chain, refuse_unmeasured_factory};

    #[test]
    fn a_measured_chain_is_not_refused() {
        for id in [1u64, 8453] {
            assert!(measured_factory_for_chain(id).is_some());
            assert!(refuse_unmeasured_factory(id).is_ok(), "chain {id}");
        }
    }

    #[test]
    fn an_unmeasured_chain_is_refused_as_not_measured() {
        let err = refuse_unmeasured_factory(42161).unwrap_err();
        assert!(err.contains("42161"), "{err}");
        assert!(err.contains("not measured"), "{err}");
        assert!(
            err.contains("not that no factory exists"),
            "None is not the territory: {err}"
        );
    }
}

#[cfg(test)]
mod module_source {
    use super::*;
    use alloy::primitives::address;

    const PROVIDER: Address = address!("00000000000000000000000000000000000000F0");

    #[test]
    fn the_makina_source_is_target_and_deployer() {
        let s = ModuleSource::makina_for_chain(8453).expect("measured");
        assert_eq!(s.call_target(), BASE_MODULE_FACTORY);
        assert_eq!(s.prediction_factory(), BASE_MODULE_FACTORY);
        assert_eq!(s.expected_provider(), None);
        assert_eq!(s.kind(), SOURCE_MAKINA);
    }

    #[test]
    fn the_orbit_provider_source_calls_the_provider_and_predicts_with_v2() {
        let s = ModuleSource::OrbitProvider {
            provider: PROVIDER,
            factory: MAKINA_FACTORY_V2,
        };
        assert_eq!(s.call_target(), PROVIDER);
        assert_eq!(s.prediction_factory(), MAKINA_FACTORY_V2);
        assert_eq!(s.expected_provider(), Some(PROVIDER));
        assert_eq!(s.kind(), SOURCE_ORBIT_PROVIDER);
    }

    #[test]
    fn both_factories_are_known_and_the_provider_is_recorded_on_three_chains() {
        assert_eq!(
            KNOWN_MODULE_FACTORIES,
            &[
                address!("6d4131Ca2c0417D29760D2e860dE62D432C3F5eB"),
                address!("DB2999734138c9a461d70Aa2FC5a20191a5CdeDA"),
            ]
        );
        let provider = address!("DC9B4F1bd77eFe78B985d4Dcfb8B30f5674bFFDe");
        for id in [1u64, 8453, 999] {
            assert_eq!(orbit_provider_for_chain(id), Some(provider), "chain {id}");
        }
        assert_eq!(ORBIT_PROVIDERS.len(), 3);
        assert_eq!(orbit_provider_for_chain(10), None);
    }

    /// Never a silent fallback between sources.
    #[test]
    fn resolution_refuses_rather_than_falls_back() {
        use ModuleSourceSetting::*;
        assert_eq!(
            resolve_module_source(8453, Makina, None, false),
            Ok(ModuleSource::MakinaFactory {
                factory: BASE_MODULE_FACTORY
            })
        );
        // Optimism has a row in neither table.
        let err = resolve_module_source(10, OrbitProvider, None, true).unwrap_err();
        assert!(err.contains("does not fall back"), "{err}");
        assert_eq!(
            resolve_module_source(8453, OrbitProvider, None, false),
            Ok(ModuleSource::OrbitProvider {
                provider: ORBIT_PROVIDER,
                factory: MAKINA_FACTORY_V2
            })
        );
        assert!(resolve_module_source(8453, OrbitProvider, Some(PROVIDER), false).is_err());
        assert!(resolve_module_source(8453, Makina, Some(PROVIDER), true).is_err());
        assert_eq!(
            resolve_module_source(8453, OrbitProvider, Some(PROVIDER), true),
            Ok(ModuleSource::OrbitProvider {
                provider: PROVIDER,
                factory: MAKINA_FACTORY_V2
            })
        );
    }
}

#[cfg(test)]
mod source_aware_prediction {
    use super::*;
    use alloy::primitives::address;

    const SAFE: Address = address!("00000000000000000000000000000000000A11CE");
    /// `0x2967EF24…b447.moduleImplementation()`.
    const V2_IMPL: Address = address!("c49acdc023031Be4c422bE989Ff60e744E9F7Ad0");

    fn v2() -> ModuleSource {
        ModuleSource::OrbitProvider {
            provider: address!("00000000000000000000000000000000000000F0"),
            factory: MAKINA_FACTORY_V2,
        }
    }

    fn salt(n: u8) -> B256 {
        let mut b = [0u8; 32];
        b[31] = n;
        B256::from(b)
    }

    /// Each row is what `0xDB29.createModuleFree` returned from the Safe on Base with walled init.
    /// The salt-0 row is the design's vector, identical on Base, Ethereum and HyperEVM.
    /// `OrbitProvider` deploys under the same per-Safe salt rule, so these are its addresses too.
    #[test]
    fn the_v2_prediction_matches_the_chain_for_salts_0_1_2() {
        for (n, expected) in [
            (0u8, address!("805198C3a40c1DBA0521297c0fdffb25afBF8fbd")),
            (1, address!("308A38BC95B2C0554D7Ae3c4D14B198F755a983b")),
            (2, address!("Deb914Ada8705Ffb21fe5fF7B0B73501e4F40CBc")),
        ] {
            assert_eq!(
                predict_module_for(&v2(), V2_IMPL, SAFE, salt(n)),
                expected,
                "salt {n}"
            );
        }
    }

    /// Non-vacuity: the source, the salt and the Safe each move the answer,
    /// and the provider address does not (it is not the deployer).
    #[test]
    fn source_salt_and_safe_each_move_the_prediction() {
        let base = predict_module_for(&v2(), V2_IMPL, SAFE, salt(0));
        let makina = ModuleSource::MakinaFactory {
            factory: BASE_MODULE_FACTORY,
        };
        assert_ne!(base, predict_module_for(&makina, V2_IMPL, SAFE, salt(0)));
        assert_ne!(base, predict_module_for(&v2(), V2_IMPL, SAFE, salt(1)));
        assert_ne!(
            base,
            predict_module_for(
                &v2(),
                V2_IMPL,
                address!("0000000000000000000000000000000000000B0B"),
                salt(0)
            )
        );
        let other_provider = ModuleSource::OrbitProvider {
            provider: address!("00000000000000000000000000000000000000F1"),
            factory: MAKINA_FACTORY_V2,
        };
        assert_eq!(
            base,
            predict_module_for(&other_provider, V2_IMPL, SAFE, salt(0))
        );
    }

    /// The Makina source predicts exactly what the free path did before.
    #[test]
    fn the_makina_source_predicts_as_before() {
        let makina = ModuleSource::MakinaFactory {
            factory: BASE_MODULE_FACTORY,
        };
        let implementation = address!("6c70b126aEd600254E0E23e44D59F0209A88216F");
        assert_eq!(
            predict_module_for(&makina, implementation, SAFE, B256::ZERO),
            predict_module_address(
                implementation,
                free_deployment_salt(SAFE, B256::ZERO),
                BASE_MODULE_FACTORY
            )
        );
    }
}

#[cfg(test)]
mod salt_selection {
    use super::*;
    use alloy::primitives::address;

    #[test]
    fn the_first_empty_salt_is_used() {
        assert_eq!(choose_module_salt(&[Ok(SaltSlot::Empty)]), Ok((0, false)));
        assert_eq!(
            choose_module_salt(&[Ok(SaltSlot::Occupied), Ok(SaltSlot::Empty)]),
            Ok((1, false))
        );
    }

    #[test]
    fn the_module_its_receipt_names_is_reused() {
        assert_eq!(
            choose_module_salt(&[Ok(SaltSlot::Occupied), Ok(SaltSlot::ThisSafes)]),
            Ok((1, true))
        );
    }

    #[test]
    fn an_occupied_prefix_asks_for_the_next_slot() {
        assert_eq!(choose_module_salt(&[Ok(SaltSlot::Occupied)]), Err(None));
        assert_eq!(choose_module_salt(&[]), Err(None));
    }

    /// Fail closed: an unreadable slot is not skipped.
    #[test]
    fn an_unreadable_slot_stops_the_search() {
        assert_eq!(
            choose_module_salt(&[Ok(SaltSlot::Occupied), Err("timeout".into())]),
            Err(Some("timeout".into()))
        );
    }

    #[test]
    fn all_occupied_refuses() {
        let all = vec![Ok(SaltSlot::Occupied); MODULE_SALT_TRIES as usize];
        let err = choose_module_salt(&all).unwrap_err().unwrap();
        // Says how many were taken and who can resolve it.
        assert!(
            err.starts_with("8 of this wallet's 8 possible module addresses"),
            "{err}"
        );
        assert!(err.contains("Makina needs to look into it"), "{err}");
    }

    #[test]
    fn salts_are_numbered_bytes32() {
        assert_eq!(module_salt(0), B256::ZERO);
        assert_eq!(
            module_salt(2).to_string(),
            "0x0000000000000000000000000000000000000000000000000000000000000002"
        );
    }

    const SAFE: Address = address!("00000000000000000000000000000000000A11CE");

    /// Owned (isOrbitModule / the factory's isMakinaXModule) and this Safe's.
    #[test]
    fn genuine_is_owned_and_this_safes() {
        assert_eq!(genuine_module_verdict(Ok(true), Ok(SAFE), SAFE), Ok(true));
        assert_eq!(
            genuine_module_verdict(Ok(false), Ok(SAFE), SAFE),
            Ok(false),
            "not isOrbitModule"
        );
        assert_eq!(
            genuine_module_verdict(
                Ok(true),
                Ok(address!("0000000000000000000000000000000000000B0B")),
                SAFE
            ),
            Ok(false),
            "another Safe's"
        );
    }

    #[test]
    fn an_unanswered_genuineness_read_is_unknown_never_genuine() {
        assert!(genuine_module_verdict(Err("x".into()), Ok(SAFE), SAFE).is_err());
        assert!(genuine_module_verdict(Ok(true), Err("x".into()), SAFE).is_err());
    }
}

#[cfg(test)]
mod provider_route_classifier {
    use super::*;

    const PIN: Option<B256> = Some(ORBIT_PROVIDER_CODE_HASH);
    const PIN_OK: Result<Option<B256>, String> = Ok(Some(ORBIT_PROVIDER_CODE_HASH));

    /// Code that isn't the pinned build, or a chain with no pin, is closed with a plain reason
    /// before FACTORY() or canCall count.
    #[test]
    fn code_that_is_not_the_pinned_build_is_closed() {
        let other = Ok(Some(B256::repeat_byte(0x11)));
        for (code, pin) in [(other.clone(), PIN), (PIN_OK, None), (other, None)] {
            assert_eq!(
                provider_route(code, pin, Ok(MAKINA_FACTORY_V2), Ok((true, 0))),
                CreationRoute::ProviderClosed(PROVIDER_NOT_PINNED.into())
            );
        }
        assert_eq!(
            PROVIDER_NOT_PINNED,
            "Orbit's module provider on this network isn't the one Orbit was built for"
        );
    }

    #[test]
    fn the_pin_is_recorded_for_every_provider_chain() {
        assert_eq!(ORBIT_PROVIDER_CODE_HASHES.len(), ORBIT_PROVIDERS.len());
        for (id, _) in ORBIT_PROVIDERS {
            assert_eq!(
                orbit_provider_code_hash_for_chain(*id),
                Some(alloy::primitives::b256!(
                    "3b04d6a86117197d8967b14a5194f8ea3891f170107f2d376b0380c86159ca25"
                )),
                "chain {id}"
            );
        }
        assert_eq!(orbit_provider_code_hash_for_chain(10), None);
    }

    #[test]
    fn only_code_the_v2_factory_and_an_immediate_grant_are_free() {
        assert_eq!(
            provider_route(PIN_OK, PIN, Ok(MAKINA_FACTORY_V2), Ok((true, 0))),
            CreationRoute::Free
        );
    }

    #[test]
    fn no_grant_is_not_authorised_yet() {
        for answer in [(false, 0), (true, 3600), (false, 3600)] {
            assert_eq!(
                provider_route(PIN_OK, PIN, Ok(MAKINA_FACTORY_V2), Ok(answer)),
                CreationRoute::ProviderClosed(PROVIDER_NOT_AUTHORISED.into()),
                "{answer:?}"
            );
        }
        assert_eq!(
            PROVIDER_NOT_AUTHORISED,
            "Makina has not authorised Orbit's module provider yet"
        );
    }

    #[test]
    fn no_code_or_another_factory_is_closed() {
        assert_eq!(
            provider_route(Ok(None), PIN, Ok(MAKINA_FACTORY_V2), Ok((true, 0))),
            CreationRoute::ProviderClosed(PROVIDER_NOT_ON_NETWORK.into())
        );
        assert_eq!(
            provider_route(PIN_OK, PIN, Ok(BASE_MODULE_FACTORY), Ok((true, 0))),
            CreationRoute::ProviderClosed(PROVIDER_WRONG_FACTORY.into())
        );
    }

    #[test]
    fn an_unanswered_read_is_unasked_not_closed() {
        for route in [
            provider_route(Err("x".into()), PIN, Ok(MAKINA_FACTORY_V2), Ok((true, 0))),
            provider_route(PIN_OK, PIN, Err("x".into()), Ok((true, 0))),
            provider_route(PIN_OK, PIN, Ok(MAKINA_FACTORY_V2), Err("x".into())),
        ] {
            assert!(matches!(route, CreationRoute::Unasked(_)), "{route:?}");
            assert!(!route.is_open());
        }
    }

    #[test]
    fn the_role_2_selector_is_create_module() {
        use alloy::sol_types::SolCall;
        assert_eq!(
            IModuleFactory::createModuleCall::SELECTOR,
            CREATE_MODULE_SELECTOR
        );
    }
}

#[cfg(test)]
mod implementation_pin {
    use super::*;
    use alloy::primitives::address;

    const SAFE: Address = address!("00000000000000000000000000000000000A11CE");

    /// Impl changed between plan and sign: the re-prediction from the live
    /// implementation lands elsewhere, so the batch is refused; a batch
    /// planned again from the live implementation passes.
    #[test]
    fn an_implementation_changed_between_plan_and_sign_is_refused() {
        let source = ModuleSource::OrbitProvider {
            provider: ORBIT_PROVIDER,
            factory: MAKINA_FACTORY_V2,
        };
        let at_plan = address!("c49acdc023031Be4c422bE989Ff60e744E9F7Ad0");
        let repointed = address!("000000000000000000000000000000000000dEaD");
        let planned = predict_module_for(&source, at_plan, SAFE, B256::ZERO);
        let now = predict_module_for(&source, repointed, SAFE, B256::ZERO);
        assert_eq!(
            creation_lands_where_planned(now, planned),
            Err("Makina updated its module; prepare setup again".to_string())
        );
        // Rebuilt from the live implementation: accepted.
        let rebuilt = predict_module_for(&source, repointed, SAFE, B256::ZERO);
        assert_eq!(creation_lands_where_planned(now, rebuilt), Ok(()));
    }
}

#[cfg(test)]
mod create_module_free_encoding_tests {
    use super::*;
    use alloy::sol_types::{SolCall, SolError, SolInterface};

    /// The factory's selector is `0x46b4265c`, and both signature strings hash to their `sol!`
    /// bindings' selectors.
    #[test]
    fn each_source_signature_hashes_to_its_binding_selector() {
        assert_eq!(
            keccak256(MAKINA_CREATE_MODULE_FREE_SIG)[..4],
            IModuleFactory::createModuleFreeCall::SELECTOR
        );
        assert_eq!(
            IModuleFactory::createModuleFreeCall::SELECTOR,
            alloy::hex!("46b4265c")
        );
        assert_eq!(
            keccak256(ORBIT_PROVIDER_CREATE_MODULE_FREE_SIG)[..4],
            ORBIT_PROVIDER_CREATE_MODULE_FREE_SELECTOR
        );
        assert_eq!(
            IOrbitProvider::createModuleFreeCall::SIGNATURE,
            ORBIT_PROVIDER_CREATE_MODULE_FREE_SIG
        );
        assert_ne!(
            ORBIT_PROVIDER_CREATE_MODULE_FREE_SELECTOR,
            IModuleFactory::createModuleFreeCall::SELECTOR
        );
    }

    /// The provider call is selector + the static init struct (8 words) +
    /// the salt: exactly two arguments, no referral word.
    #[test]
    fn the_provider_call_has_the_new_selector_and_exactly_two_args() {
        let safe = Address::repeat_byte(0x5a);
        let salt = B256::repeat_byte(0x01);
        let data = IOrbitProvider::createModuleFreeCall {
            params: walled_init(safe),
            salt,
        }
        .abi_encode();
        assert_eq!(data[..4], ORBIT_PROVIDER_CREATE_MODULE_FREE_SELECTOR);
        assert_eq!(data.len(), 4 + 32 * (8 + 1));
        assert_eq!(&data[data.len() - 32..], salt.as_slice());
        let back = IOrbitProvider::createModuleFreeCall::abi_decode(&data).unwrap();
        assert_eq!(back.params.safe, safe);
        assert_eq!(back.salt, salt);
        // The factory's call of the same creation is one word longer.
        let factory = IModuleFactory::createModuleFreeCall {
            params: walled_init(safe),
            salt,
            referralKey: B256::ZERO,
        }
        .abi_encode();
        assert_eq!(factory.len(), data.len() + 32);
    }

    #[test]
    fn create_module_free_sig_follows_the_source() {
        let makina = ModuleSource::MakinaFactory {
            factory: Address::repeat_byte(1),
        };
        let orbit = ModuleSource::OrbitProvider {
            provider: Address::repeat_byte(2),
            factory: MAKINA_FACTORY_V2,
        };
        assert_eq!(
            create_module_free_sig(&makina),
            MAKINA_CREATE_MODULE_FREE_SIG
        );
        assert_eq!(
            create_module_free_sig(&orbit),
            ORBIT_PROVIDER_CREATE_MODULE_FREE_SIG
        );
        assert!(is_create_module_free_sig(MAKINA_CREATE_MODULE_FREE_SIG));
        assert!(is_create_module_free_sig(
            ORBIT_PROVIDER_CREATE_MODULE_FREE_SIG
        ));
        assert!(!is_create_module_free_sig("enableModule(address)"));
    }

    /// `NotOrbitModule(address)` revert data decodes through the provider's error enum.
    #[test]
    fn not_orbit_module_revert_data_decodes() {
        let module = Address::repeat_byte(0x77);
        let data = IOrbitProvider::NotOrbitModule { module }.abi_encode();
        assert_eq!(
            data[..4],
            keccak256("NotOrbitModule(address)")[..4],
            "selector follows the renamed error"
        );
        match IOrbitProvider::IOrbitProviderErrors::abi_decode(&data).unwrap() {
            IOrbitProvider::IOrbitProviderErrors::NotOrbitModule(e) => {
                assert_eq!(e.module, module)
            }
            _ => panic!("decoded as another provider error"),
        }
        let mut old = keccak256("NotOurs(address)")[..4].to_vec();
        old.extend_from_slice(&data[4..]);
        assert!(IOrbitProvider::IOrbitProviderErrors::abi_decode(&old).is_err());
    }
}
