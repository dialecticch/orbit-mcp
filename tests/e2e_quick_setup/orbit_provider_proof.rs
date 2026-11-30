//! Standalone fork proof of OrbitProvider: a real Safe on a Base fork creates
//! its module through the vendored OrbitProvider, the module takes every setter
//! Orbit's setup batch emits, a swap shows how the 20 bps fee meets
//! maxSwapLossBps, and the provider refuses what it must.
//!
//! Run: `ORBIT_E2E_RPC_BASE=<Base RPC> cargo test --test e2e_quick_setup
//! orbit_provider_proof -- --ignored --nocapture`. Lines starting `RESULT`
//! are the evidence output.
use crate::orbit_provider_fork::{self as h, IForkAccessManager, IOrbitProvider, RoleGrant};
use alloy::{
    network::TransactionBuilder as _,
    primitives::{Address, B256, U256, address, b256},
    providers::Provider,
    signers::local::PrivateKeySigner,
    sol,
    sol_types::{SolCall, SolError, SolEvent},
};
use orbit_mcp::{
    chain::{
        module::{IERC20, IMakinaXModule, IMultiSend, ISafe},
        module_factory as mf,
    },
    onboard::{deploy, transfer},
};

const USDC: Address = address!("833589fCD6eDb6E08f4c7C32D4f71b54bdA02913");
const USDBC: Address = address!("d9aAEc86B65D86f6A7B5B1b0c42FFA531710b6CA");
/// Chainlink USDC / USD on Base. Both tokens route through it, so the
/// module values one USDbC at exactly one USDC and the swap's loss is
/// exactly the shortfall the test chooses.
const USDC_USD_FEED: Address = address!("7e860098F58bBFC8648a4311b374B1D669a2bc6B");
const STALENESS: u64 = 30 * 24 * 3600;
const SWAPPER_ID: u16 = 1;
const ONE_THOUSAND: u64 = 1_000_000_000; // 1,000 tokens at 6 decimals
/// Prediction vector.
const VECTOR_SAFE: Address = address!("00000000000000000000000000000000000A11CE");
const VECTOR_MODULE: Address = address!("805198C3a40c1DBA0521297c0fdffb25afBF8fbd");
const VECTOR_IMPL: Address = address!("c49acdc023031Be4c422bE989Ff60e744E9F7Ad0");

sol! {
    interface ForkSetters {
        function setFeedRoute(address token, address feed1, uint256 stalenessThreshold1, address feed2, uint256 stalenessThreshold2) external;
        function setFallbackHandler(address handler) external;
        function feeCollector() external view returns (address);
        function transferFrom(address from, address to, uint256 amount) external returns (bool);
        function approve(address spender, uint256 amount) external returns (bool);
    }
    interface ForkErrors {
        error MaxValueLossExceeded();
        error FailedDeployment();
        error UnauthorizedCaller();
    }
}

fn selector_of(revert: &Option<alloy::primitives::Bytes>) -> String {
    match revert {
        Some(b) if b.len() >= 4 => format!("0x{}", alloy::hex::encode(&b[..4])),
        Some(b) => format!("0x{}", alloy::hex::encode(b)),
        None => "no revert data".into(),
    }
}

#[tokio::test]
#[ignore = "fresh isolated Base fork; requires ORBIT_E2E_RPC_BASE"]
async fn orbit_provider_creates_walled_modules_through_the_safe_on_a_base_fork() {
    let fork = h::spawn_base_fork();
    let reader = h::reader(&fork);
    assert_eq!(reader.get_chain_id().await.unwrap(), 8453);
    let head = reader.get_block_number().await.unwrap();
    let (_, commit) = h::provider_creation_code();
    println!("RESULT fork: Base block {head}; OrbitProvider from {commit}");

    let key = PrivateKeySigner::random();
    let operator = key.address();
    let signed = h::funded_signer(&fork, &reader, key).await;
    let admin = PrivateKeySigner::random().address();
    let (provider, deployed_here) = h::orbit_provider_on_fork(&signed).await;
    println!(
        "RESULT provider: {provider} ({})",
        if deployed_here {
            "no code on chain yet; the vendored build deployed on the fork by CREATE2 with production args, landing on the provisional address"
        } else {
            "the provisional production address, already on chain"
        }
    );
    let p = IOrbitProvider::new(provider, &reader);
    assert_eq!(
        p.FEE_FREE().call().await.unwrap(),
        U256::from(2_000_000_000_000_000u64)
    );
    let grant = h::grant_create_module_role(&reader, provider).await;
    match &grant {
        RoleGrant::Granted {
            admin,
            admin_role,
            execution_delay,
        } => println!(
            "RESULT grant: role 2 granted by impersonated admin {admin} (role {admin_role}, \
             execution delay {execution_delay}s, warped); canCall(provider, 0xDB29, 0x4787a794) == (true, 0)"
        ),
        RoleGrant::Stubbed => println!("RESULT grant: STUBBED canCall (no admin found)"),
        RoleGrant::AlreadyLive => {
            println!("RESULT grant: Makina's real role-2 grant is already live on the forked chain")
        }
    }

    // A real Safe on the fork, owned by the test key alone (FIXTURE).
    let safe = crate::agent_owned_safe_fixture(&signed, &reader, operator).await;

    // (a) provider.predict == Orbit's Rust predictor with factory 0xDB29.
    let registry = mf::IModuleFactory::new(h::MAKINA_FACTORY_V2, &reader)
        .registry()
        .call()
        .await
        .unwrap();
    assert_eq!(
        registry,
        h::REGISTRY_V2,
        "0xDB29's registry (signed packages pin it)"
    );
    let implementation = mf::IModuleImplementationRegistry::new(registry, &reader)
        .moduleImplementation()
        .call()
        .await
        .unwrap();
    for salt in [B256::ZERO, B256::with_last_byte(1), B256::with_last_byte(2)] {
        let rust = mf::predict_module_address(
            implementation,
            mf::free_deployment_salt(safe, salt),
            h::MAKINA_FACTORY_V2,
        );
        assert_eq!(
            p.predict(safe, salt).call().await.unwrap(),
            rust,
            "salt {salt}"
        );
    }
    let vector = p.predict(VECTOR_SAFE, B256::ZERO).call().await.unwrap();
    if implementation == VECTOR_IMPL {
        assert_eq!(vector, VECTOR_MODULE, "the 17 Nov prediction vector");
    }
    let salt = deploy::QUICK_SETUP_MODULE_SALT;
    let predicted = mf::predict_module_address(
        implementation,
        mf::free_deployment_salt(safe, salt),
        h::MAKINA_FACTORY_V2,
    );
    // The provider's own two-argument createModuleFree: no referral key.
    let create = mf::IOrbitProvider::createModuleFreeCall {
        params: mf::walled_init(safe),
        salt,
    }
    .abi_encode();
    assert_eq!(create[..4], mf::ORBIT_PROVIDER_CREATE_MODULE_FREE_SELECTOR);
    let simulated = h::call_from(&reader, safe, provider, create.clone())
        .await
        .expect("eth_call createModuleFree from the Safe");
    let simulated =
        mf::IOrbitProvider::createModuleFreeCall::abi_decode_returns(&simulated).unwrap();
    assert_eq!(simulated, predicted, "eth_call from the Safe == prediction");
    println!(
        "RESULT (a): PASS predict == Rust predictor (0xDB29, impl {implementation} from registry \
         {registry}) for salts 0,1,2; eth_call createModuleFree from the Safe == {predicted}; \
         vector 0x…0A11CE salt 0 -> {vector}"
    );

    // (b) the Safe execs createModuleFree through execTransaction.
    assert!(reader.get_code_at(predicted).await.unwrap().is_empty());
    assert!(
        h::safe_exec(&signed, safe, operator, provider, create.clone(), 0).await,
        "execTransaction(provider.createModuleFree) failed"
    );
    let module = predicted;
    assert!(
        !reader.get_code_at(module).await.unwrap().is_empty(),
        "module at prediction"
    );
    let m = IMakinaXModule::new(module, &reader);
    assert_eq!(
        m.operatingMode().call().await.unwrap(),
        mf::REQUIRED_INITIAL_MODE
    );
    assert_eq!(m.allowedInstrRoot().call().await.unwrap(), B256::ZERO);
    assert_eq!(module_provider(&reader, module).await, provider);
    assert_eq!(
        m.swapFeeRate().call().await.unwrap(),
        p.FEE_FREE().call().await.unwrap()
    );
    assert_eq!(m.safe().call().await.unwrap(), safe);
    assert_eq!(m.registry().call().await.unwrap(), registry);
    assert!(
        mf::IModuleFactory::new(h::MAKINA_FACTORY_V2, &reader)
            .isMakinaXModule(module)
            .call()
            .await
            .unwrap()
    );
    assert!(
        !mf::IModuleFactory::new(h::LEGACY_FACTORY, &reader)
            .isMakinaXModule(module)
            .call()
            .await
            .unwrap()
    );
    assert!(p.isOrbitModule(module).call().await.unwrap());
    // The provider supplies Orbit's referral key itself, and the factory
    // records it on the creation.
    assert_eq!(
        p.ORBIT_REFERRAL_KEY().call().await.unwrap(),
        deploy::ORBIT_REFERRAL_KEY
    );
    let created = reader
        .get_logs(
            &alloy::rpc::types::Filter::new()
                .address(h::MAKINA_FACTORY_V2)
                .event_signature(mf::IModuleFactory::MakinaXModuleCreated::SIGNATURE_HASH)
                .topic1(module.into_word())
                .from_block(head + 1), // local fork blocks only
        )
        .await
        .unwrap();
    assert_eq!(created.len(), 1, "{created:?}");
    assert_eq!(
        created[0].topics()[3],
        deploy::ORBIT_REFERRAL_KEY,
        "MakinaXModuleCreated.referralKey"
    );
    println!(
        "RESULT (b): referral: ORBIT_REFERRAL_KEY() = \"dialectic-orbit\" and \
         MakinaXModuleCreated(module, _, referralKey = \"dialectic-orbit\") from 0xDB29"
    );
    println!(
        "RESULT (b): PASS module {module} at the prediction via execTransaction; WALLED, root 0, \
         provider() = OrbitProvider, swapFeeRate() = 2e15 (20 bps), safe() = Safe, registry() = \
         {registry}; 0xDB29.isMakinaXModule = true (0x6d41: false); isOrbitModule = true"
    );

    // (c) every setter Orbit's setup batch emits, in one MultiSend batch.
    let guardian = PrivateKeySigner::random().address();
    let donor_key = PrivateKeySigner::random();
    let donor = donor_key.address();
    let root = B256::from([0x42; 32]);
    let setters: Vec<(&str, Address, Vec<u8>)> = vec![
        (
            "enableModule",
            safe,
            ISafe::enableModuleCall { module }.abi_encode(),
        ),
        (
            "setFallbackHandler",
            safe,
            ForkSetters::setFallbackHandlerCall {
                handler: deploy::SAFE_FALLBACK_HANDLER,
            }
            .abi_encode(),
        ),
        ("setFeedRoute(USDC)", module, feed_route(USDC)),
        ("setFeedRoute(USDbC)", module, feed_route(USDBC)),
        (
            "setAccountingCurrency",
            module,
            IMakinaXModule::setAccountingCurrencyCall {
                newAccountingCurrency: USDC,
            }
            .abi_encode(),
        ),
        (
            "setMaxPositionIncreaseLossBps",
            module,
            IMakinaXModule::setMaxPositionIncreaseLossBpsCall {
                newMaxPositionIncreaseLossBps: U256::from(50),
            }
            .abi_encode(),
        ),
        (
            "setMaxPositionDecreaseLossBps",
            module,
            IMakinaXModule::setMaxPositionDecreaseLossBpsCall {
                newMaxPositionDecreaseLossBps: U256::from(50),
            }
            .abi_encode(),
        ),
        ("setMaxSwapLossBps", module, swap_cap(100)),
        (
            "setInstrCooldownDuration",
            module,
            IMakinaXModule::setInstrCooldownDurationCall {
                newInstrCooldownDuration: U256::from(600),
            }
            .abi_encode(),
        ),
        (
            "setSwapCooldownDuration",
            module,
            IMakinaXModule::setSwapCooldownDurationCall {
                newSwapCooldownDuration: U256::from(600),
            }
            .abi_encode(),
        ),
        (
            "setBridgeCooldownDuration",
            module,
            IMakinaXModule::setBridgeCooldownDurationCall {
                newBridgeCooldownDuration: U256::from(3600),
            }
            .abi_encode(),
        ),
        (
            "setSwapperTargets",
            module,
            IMakinaXModule::setSwapperTargetsCall {
                swapperId: SWAPPER_ID,
                approvalTarget: donor,
                executionTarget: USDBC,
            }
            .abi_encode(),
        ),
        (
            "setMaxBridgeLossBps",
            module,
            IMakinaXModule::setMaxBridgeLossBpsCall {
                bridgeId: 1,
                maxLossBps: U256::from(10),
            }
            .abi_encode(),
        ),
        (
            "addRecipient",
            module,
            IMakinaXModule::addRecipientCall {
                destinationChainId: U256::from(1),
                recipient: safe,
            }
            .abi_encode(),
        ),
        (
            "addOperator",
            module,
            IMakinaXModule::addOperatorCall {
                newOperator: operator,
            }
            .abi_encode(),
        ),
        (
            "addGuardian",
            module,
            IMakinaXModule::addGuardianCall {
                newGuardian: guardian,
            }
            .abi_encode(),
        ),
        (
            "setOperatingMode(FENCED)",
            module,
            IMakinaXModule::setOperatingModeCall { newMode: 1 }.abi_encode(),
        ),
        (
            "setOperatingMode(WALLED)",
            module,
            IMakinaXModule::setOperatingModeCall { newMode: 2 }.abi_encode(),
        ),
        (
            "setAllowedInstrRoot",
            module,
            IMakinaXModule::setAllowedInstrRootCall { newRoot: root }.abi_encode(),
        ),
    ];
    assert_eq!(
        &setters.last().unwrap().2[..4],
        &alloy::hex!("b6e4b2da"),
        "setAllowedInstrRoot selector"
    );
    let inner: Vec<transfer::InnerCall> = setters
        .iter()
        .map(|(_, to, data)| transfer::InnerCall {
            to: *to,
            data: data.clone(),
            value: U256::ZERO,
        })
        .collect();
    let batch = IMultiSend::multiSendCall {
        transactions: transfer::encode_multisend(&inner).into(),
    }
    .abi_encode();
    if !h::safe_exec(
        &signed,
        safe,
        operator,
        transfer::MULTISEND_CALL_ONLY,
        batch,
        1,
    )
    .await
    {
        let mut failed = Vec::new();
        for (name, to, data) in &setters {
            if let Err(r) = h::call_from(&reader, safe, *to, data.clone()).await {
                failed.push(format!("{name} ({})", selector_of(&r)));
            }
        }
        panic!("the setup batch reverted; setters refused alone: {failed:?}");
    }
    assert!(
        ISafe::new(safe, &reader)
            .isModuleEnabled(module)
            .call()
            .await
            .unwrap()
    );
    assert_eq!(m.allowedInstrRoot().call().await.unwrap(), root);
    assert_eq!(m.operatingMode().call().await.unwrap(), 2);
    assert_eq!(m.maxSwapLossBps().call().await.unwrap(), U256::from(100));
    assert_eq!(
        m.maxPositionIncreaseLossBps().call().await.unwrap(),
        U256::from(50)
    );
    assert_eq!(
        m.maxPositionDecreaseLossBps().call().await.unwrap(),
        U256::from(50)
    );
    assert_eq!(
        m.instrCooldownDuration().call().await.unwrap(),
        U256::from(600)
    );
    assert_eq!(
        m.swapCooldownDuration().call().await.unwrap(),
        U256::from(600)
    );
    assert_eq!(
        m.bridgeCooldownDuration().call().await.unwrap(),
        U256::from(3600)
    );
    assert_eq!(m.accountingCurrency().call().await.unwrap(), USDC);
    assert_eq!(
        m.getMaxBridgeLossBps(1).call().await.unwrap(),
        U256::from(10)
    );
    assert!(
        m.isWhitelistedRecipient(U256::from(1), safe)
            .call()
            .await
            .unwrap()
    );
    assert!(m.isOperator(operator).call().await.unwrap());
    assert!(m.isGuardian(guardian).call().await.unwrap());
    let targets = m.getSwapperTargets(SWAPPER_ID).call().await.unwrap();
    assert_eq!(
        (targets.approvalTarget, targets.executionTarget),
        (donor, USDBC)
    );
    let names: Vec<&str> = setters.iter().map(|(n, _, _)| *n).collect();
    println!(
        "RESULT (c): PASS one MultiSendCallOnly batch through execTransaction, every value read \
         back: {}",
        names.join(", ")
    );

    // (d) the 20 bps swap fee against maxSwapLossBps.
    let donor_signed = h::funded_signer(&fork, &reader, donor_key).await;
    deal(&reader, USDC, safe, 10 * ONE_THOUSAND).await;
    deal(&reader, USDBC, donor, 10 * ONE_THOUSAND).await;
    let approved = donor_signed
        .send_transaction(
            alloy::rpc::types::TransactionRequest::default()
                .to(USDBC)
                .input(
                    ForkSetters::approveCall {
                        spender: module,
                        amount: U256::MAX,
                    }
                    .abi_encode()
                    .into(),
                ),
        )
        .await
        .unwrap()
        .get_receipt()
        .await
        .unwrap();
    assert!(approved.status());
    let collector = ForkSetters::feeCollectorCall {}.abi_encode();
    let collector = h::call_from(&reader, operator, registry, collector)
        .await
        .unwrap();
    let collector = ForkSetters::feeCollectorCall::abi_decode_returns(&collector).unwrap();
    // (cap bps, value the counterparty returns per 10,000 sent)
    let cases: [(u64, u64); 6] = [
        (0, 10_000),
        (10, 10_000),
        (10, 9_995),
        (10, 9_985),
        (100, 10_000),
        (100, 9_950),
    ];
    let mut outcomes = Vec::new();
    for (cap, per_10k) in cases {
        let snap = h::snapshot(&reader).await;
        if let Err(why) = h::try_safe_exec(&signed, safe, operator, module, swap_cap(cap), 0).await
        {
            panic!("the Safe could not set maxSwapLossBps = {cap}: {why}");
        }
        let out = U256::from(ONE_THOUSAND) * U256::from(per_10k) / U256::from(10_000u64);
        let order = IMakinaXModule::SwapOrder {
            swapperId: SWAPPER_ID,
            data: ForkSetters::transferFromCall {
                from: donor,
                to: module,
                amount: out,
            }
            .abi_encode()
            .into(),
            inputToken: USDC,
            outputToken: USDBC,
            inputAmount: U256::from(ONE_THOUSAND),
            minOutputAmount: U256::ZERO,
        };
        let swap = IMakinaXModule::swapCall { order }.abi_encode();
        let safe_before = balance(&reader, USDBC, safe).await;
        let fee_before = balance(&reader, USDBC, collector).await;
        let outcome = match h::call_from(&reader, operator, module, swap.clone()).await {
            Ok(_) => {
                let r = signed
                    .send_transaction(
                        alloy::rpc::types::TransactionRequest::default()
                            .to(module)
                            .input(swap.into())
                            .with_gas_limit(2_000_000),
                    )
                    .await
                    .unwrap()
                    .get_receipt()
                    .await
                    .unwrap();
                assert!(r.status(), "the simulated swap reverted when sent");
                let got = balance(&reader, USDBC, safe).await - safe_before;
                let fee = balance(&reader, USDBC, collector).await - fee_before;
                assert_eq!(
                    got + fee,
                    out,
                    "the Safe and the collector split the output"
                );
                assert_eq!(
                    fee,
                    out * U256::from(20u64) / U256::from(10_000u64),
                    "fee is 20 bps of output"
                );
                let owner_loss_bps = (U256::from(ONE_THOUSAND) - got) * U256::from(10_000u64)
                    / U256::from(ONE_THOUSAND);
                SwapOutcome::Allowed {
                    got,
                    fee,
                    owner_loss_bps,
                }
            }
            Err(r) => SwapOutcome::Refused(selector_of(&r)),
        };
        println!(
            "RESULT (d) cap {cap} bps, counterparty slippage {} bps: {outcome:?}",
            10_000 - per_10k
        );
        outcomes.push(((cap, per_10k), outcome));
        h::revert_to(&reader, snap).await;
    }
    let max_loss = format!(
        "0x{}",
        alloy::hex::encode(ForkErrors::MaxValueLossExceeded::SELECTOR)
    );
    let at = |cap, per| &outcomes.iter().find(|(k, _)| *k == (cap, per)).unwrap().1;
    // Non-vacuity: the check is live, 15 bps of real slippage over a 10 bps cap is refused.
    assert_eq!(at(10, 9_985), &SwapOutcome::Refused(max_loss.clone()));
    let fee_counts = matches!(at(10, 10_000), SwapOutcome::Refused(_));
    println!(
        "RESULT (d) FINDING: the 20 bps fee {} against maxSwapLossBps (cap 0 / 10 bps with no \
         slippage: {:?} / {:?})",
        if fee_counts {
            "COUNTS"
        } else {
            "does NOT count"
        },
        at(0, 10_000),
        at(10, 10_000)
    );
    // Pinned from the module source (fee taken after the loss check) and the fork run.
    assert!(
        !fee_counts,
        "the fee now counts against maxSwapLossBps; owners with tight caps see swaps refused"
    );
    assert!(matches!(at(0, 10_000), SwapOutcome::Allowed { .. }));
    assert!(matches!(at(10, 9_995), SwapOutcome::Allowed { .. }));
    assert!(matches!(at(100, 9_950), SwapOutcome::Allowed { .. }));

    // (e) negative cases.
    let probe_salt = B256::with_last_byte(7);
    let probe = mf::IOrbitProvider::createModuleFreeCall {
        params: mf::walled_init(safe),
        salt: probe_salt,
    }
    .abi_encode();
    let unroled = h::deploy_orbit_provider(&signed, admin).await;
    let no_role = h::call_from(&reader, safe, unroled, probe.clone())
        .await
        .unwrap_err();
    let expected = IForkAccessManager::AccessManagedUnauthorized { caller: unroled }.abi_encode();
    assert_eq!(
        no_role.as_ref().map(|b| b.to_vec()),
        Some(expected),
        "no role -> AccessManagedUnauthorized(provider)"
    );
    let not_safe = h::call_from(&reader, operator, provider, probe.clone())
        .await
        .unwrap_err();
    assert_eq!(
        selector_of(&not_safe),
        format!(
            "0x{}",
            alloy::hex::encode(IOrbitProvider::NotSafe::SELECTOR)
        )
    );
    // Fee setters are admin-only: anyone else, the Safe included, gets NotAdmin().
    let not_admin = format!(
        "0x{}",
        alloy::hex::encode(IOrbitProvider::NotAdmin::SELECTOR)
    );
    for (caller, name) in [(operator, "operator"), (safe, "Safe")] {
        for data in [
            IOrbitProvider::setFeeFreeCall { module }.abi_encode(),
            IOrbitProvider::setFeeBasicCall { module }.abi_encode(),
            IOrbitProvider::setFeeProCall { module }.abi_encode(),
        ] {
            let refused = h::call_from(&reader, caller, provider, data)
                .await
                .unwrap_err();
            assert_eq!(
                selector_of(&refused),
                not_admin,
                "fee setter from the {name}"
            );
        }
    }
    // The admin's fee setters on anything that is not an Orbit module:
    // NotOrbitModule(module).
    let provider_admin = p.ADMIN().call().await.unwrap();
    let stranger = Address::repeat_byte(0x3c);
    let not_orbit = h::call_from(
        &reader,
        provider_admin,
        provider,
        IOrbitProvider::setFeeBasicCall { module: stranger }.abi_encode(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        not_orbit.as_ref().map(|b| b.to_vec()),
        Some(IOrbitProvider::NotOrbitModule { module: stranger }.abi_encode()),
        "admin fee setter on a non-Orbit module"
    );
    let again = h::call_from(&reader, safe, provider, create.clone())
        .await
        .unwrap_err();
    let failed_deployment = format!(
        "0x{}",
        alloy::hex::encode(ForkErrors::FailedDeployment::SELECTOR)
    );
    assert_eq!(
        selector_of(&again),
        failed_deployment,
        "taken address reverts"
    );
    assert!(!h::safe_exec(&signed, safe, operator, provider, create.clone(), 0).await);
    // A role-2 holder squats this Safe's salt-1 address through 0xDB29 directly.
    let squat_salt = B256::with_last_byte(1);
    let squatted = p.predict(safe, squat_salt).call().await.unwrap();
    let squat_note = match squat(&reader, safe, squat_salt, None).await {
        Some(squatter) => {
            assert!(!reader.get_code_at(squatted).await.unwrap().is_empty());
            let sm = IMakinaXModule::new(squatted, &reader);
            assert_eq!(sm.safe().call().await.unwrap(), safe);
            assert_ne!(module_provider(&reader, squatted).await, provider);
            assert!(!p.isOrbitModule(squatted).call().await.unwrap());
            let refused = h::call_from(
                &reader,
                safe,
                provider,
                mf::IOrbitProvider::createModuleFreeCall {
                    params: mf::walled_init(safe),
                    salt: squat_salt,
                }
                .abi_encode(),
            )
            .await
            .unwrap_err();
            assert_eq!(selector_of(&refused), failed_deployment);
            format!(
                "squat by role-2 holder {squatter} at {squatted}: safe() = this Safe but provider() != \
                 OrbitProvider and isOrbitModule = false; createModuleFree(salt 1) -> {}",
                selector_of(&refused)
            )
        }
        None => "squat case skipped: no role-2 holder with zero delay found".into(),
    };
    // Forgery: a role-2 holder names OrbitProvider as the module's provider
    // (and charges no fee) on a fresh salt. Does isOrbitModule tell it apart?
    let forge_salt = B256::with_last_byte(2);
    let forged = p.predict(safe, forge_salt).call().await.unwrap();
    let forge_note = match squat(&reader, safe, forge_salt, Some(provider)).await {
        Some(squatter) => {
            assert!(!reader.get_code_at(forged).await.unwrap().is_empty());
            let fm = IMakinaXModule::new(forged, &reader);
            assert_eq!(fm.safe().call().await.unwrap(), safe);
            assert_eq!(module_provider(&reader, forged).await, provider);
            let fee = fm.swapFeeRate().call().await.unwrap();
            let recognised = p.isOrbitModule(forged).call().await.unwrap();
            format!(
                "FORGERY by role-2 holder {squatter} via 0xDB29.createModule(initialProvider = \
                 OrbitProvider, fee 0) at {forged}: safe() = this Safe, provider() = OrbitProvider, \
                 swapFeeRate() = {fee}, isOrbitModule = {recognised}"
            )
        }
        None => "forgery case skipped: no role-2 holder with zero delay found".into(),
    };
    println!("RESULT (e) squat/forgery: {squat_note}; {forge_note}");
    println!(
        "RESULT (e): PASS no role -> AccessManagedUnauthorized({unroled}); caller not params.safe \
         -> NotSafe() {}; setFeeFree/Basic/Pro from the operator or the Safe -> NotAdmin() \
         {not_admin}; admin setFeeBasic(non-Orbit module) -> NotOrbitModule(address) {}; \
         predicted address taken -> FailedDeployment() {} and the Safe's \
         execTransaction fails; {squat_note}",
        selector_of(&not_safe),
        selector_of(&not_orbit),
        selector_of(&again)
    );
    let _ = grant;
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SwapOutcome {
    Allowed {
        got: U256,
        fee: U256,
        owner_loss_bps: U256,
    },
    Refused(String),
}

fn feed_route(token: Address) -> Vec<u8> {
    ForkSetters::setFeedRouteCall {
        token,
        feed1: USDC_USD_FEED,
        stalenessThreshold1: U256::from(STALENESS),
        feed2: Address::ZERO,
        stalenessThreshold2: U256::ZERO,
    }
    .abi_encode()
}

fn swap_cap(bps: u64) -> Vec<u8> {
    IMakinaXModule::setMaxSwapLossBpsCall {
        newMaxSwapLossBps: U256::from(bps),
    }
    .abi_encode()
}

async fn deal(
    reader: &orbit_mcp::chain::provider::RootProvider,
    token: Address,
    to: Address,
    amount: u64,
) {
    reader
        .raw_request::<_, serde_json::Value>(
            "anvil_dealERC20".into(),
            (to, token, U256::from(amount)),
        )
        .await
        .expect("anvil_dealERC20");
    assert_eq!(balance(reader, token, to).await, U256::from(amount));
}

async fn balance(
    reader: &orbit_mcp::chain::provider::RootProvider,
    token: Address,
    who: Address,
) -> U256 {
    IERC20::new(token, reader)
        .balanceOf(who)
        .call()
        .await
        .unwrap()
}

/// A current role-2 holder with no execution delay creates a module for
/// `safe` under `keccak256(abi.encode(safe, salt))` straight on 0xDB29,
/// occupying the address OrbitProvider would use, naming `initial_provider`
/// (`None`: the squatter itself). Returns the squatter.
async fn squat(
    reader: &orbit_mcp::chain::provider::RootProvider,
    safe: Address,
    salt: B256,
    initial_provider: Option<Address>,
) -> Option<Address> {
    let holder: Address = address!("62244C74e1d09b3D86EF7342d354b5D7770bDE10");
    let am = IForkAccessManager::new(h::ACCESS_MANAGER, reader);
    let r = am
        .hasRole(h::CREATE_MODULE_ROLE, holder)
        .call()
        .await
        .ok()?;
    if !r.isMember || r.executionDelay != 0 {
        return None;
    }
    reader
        .raw_request::<_, serde_json::Value>("anvil_impersonateAccount".into(), (holder,))
        .await
        .ok()?;
    h::set_balance(reader, holder).await;
    let data = mf::IModuleFactory::createModuleCall {
        params: mf::walled_init(safe),
        serviceParams: mf::MakinaXModuleServiceParams {
            initialProvider: initial_provider.unwrap_or(holder),
            initialSwapFeeRate: U256::ZERO,
        },
        salt: mf::free_deployment_salt(safe, salt),
        referralKey: b256!("0000000000000000000000000000000000000000000000000000000000000000"),
    }
    .abi_encode();
    h::send_as(reader, holder, h::MAKINA_FACTORY_V2, data).await;
    Some(holder)
}

/// `module.provider()`: called raw because the generated instance's
/// `provider()` is the RPC handle, not the contract getter.
async fn module_provider(
    reader: &orbit_mcp::chain::provider::RootProvider,
    module: Address,
) -> Address {
    let out = h::call_from(
        reader,
        Address::ZERO,
        module,
        IMakinaXModule::providerCall {}.abi_encode(),
    )
    .await
    .expect("provider()");
    IMakinaXModule::providerCall::abi_decode_returns(&out).unwrap()
}
