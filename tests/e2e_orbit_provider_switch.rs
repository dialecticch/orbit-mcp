//! Switch-on fork e2e for the OrbitProvider module source.
//!
//! One isolated Base fork (`ORBIT_E2E_RPC_BASE`), OrbitProvider at its
//! production address (`module_factory::ORBIT_PROVIDER`; deployed on the fork
//! by the harness when it has no code yet), and Orbit configured with
//! `[modules.networks.base] source =
//! "orbit_provider"` plus the dev-mode provider override. Its own binary, and
//! one test, because the resolved module sources are process-wide: the switch
//! must never leak into the other e2e binaries.
//!
//! Scenarios, in order on the same fork:
//! 1. no role 2 yet → the route is closed and the executor refuses before any
//!    Safe is created;
//! 2. first setup end to end (Safe, planned module, owner batch creating and
//!    enabling it, genuineness and the receipt-first chain read);
//! 3. an existing Makina-factory Safe (old receipt) stays green with the
//!    switch on;
//! 4. a squatter at salt 0 → the module is planned and created at salt 1;
//! 5. the implementation changes between plan and execute → MODULE_UPDATED,
//!    then the re-plan (config + receipt rewritten) succeeds and the
//!    re-planned batch lands.
#![cfg(feature = "write")]

#[allow(dead_code, unused_imports)]
#[path = "e2e_quick_setup/orbit_provider_fork.rs"]
mod h;

use alloy::primitives::{Address, B256, U256, address};
use alloy::providers::Provider as _;
use alloy::signers::local::PrivateKeySigner;
use alloy::sol_types::SolCall;
use orbit_mcp::chain::module_factory::{self as mf, CreationRoute, ModuleSource};
use orbit_mcp::chain::provider::RootProvider;
use orbit_mcp::onboard::quick_setup::{self as qs, ChainSays, QuickSetupState};
use orbit_mcp::onboard::setup_batch::ModuleCreation;

/// `0x2967…`'s storage slot holding `moduleImplementation()`.
const REGISTRY_IMPL_SLOT: B256 =
    alloy::primitives::b256!("4beb210bfd081278a622cf0bfc4205f1b28ead26433fdc51dbca18648292f301");
/// A current role-2 holder with no execution delay (the harness notes).
const ROLE_2_HOLDER: Address = address!("62244C74e1d09b3D86EF7342d354b5D7770bDE10");

fn machine_cfg(safe: Address, module: Address) -> orbit_mcp::settings::MachineConfig {
    let s: orbit_mcp::settings::Settings = toml::from_str(&format!(
        "[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n[safes.base-safe]\nchain = \"base\"\nsafe = \"{safe}\"\nmodule = \"{module}\"\n"
    ))
    .unwrap();
    s.machines["base-safe"].clone()
}

/// The owner's setup batch for a missing module, folded exactly as the
/// proposal path folds it, executed by the single owner through the Safe.
async fn run_owner_batch(
    owner_signed: &RootProvider,
    owner: Address,
    safe: Address,
    module: Address,
    creation: &ModuleCreation,
) -> bool {
    let cfg = machine_cfg(safe, module);
    let calls = vec![
        orbit_mcp::onboard::setup_batch::module_creation_call("base-safe", &cfg, module, creation)
            .expect("the creation call"),
        orbit_mcp::owner_tx::OwnerCall {
            to: safe,
            sig: "enableModule(address)".into(),
            args: vec![format!("{module:?}")],
            summary: "enable".into(),
        },
    ];
    let (batch, _) =
        orbit_mcp::owner_tx::build_batch("t", "t", 8453, safe, 0, &calls).expect("batch");
    let shown: Vec<orbit_mcp::onboard::batch_show::ShownCall> = serde_json::to_value(&batch)
        .unwrap()["transactions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| orbit_mcp::onboard::batch_show::ShownCall {
            to: t["to"].as_str().unwrap().parse().unwrap(),
            data: t["data"].as_str().unwrap().to_string(),
            value: U256::ZERO,
        })
        .collect();
    let (to, value, data, op) = orbit_mcp::onboard::batch_show::fold(&shown).expect("fold");
    assert_eq!(value, U256::ZERO);
    h::safe_exec(owner_signed, safe, owner, to, data, op).await
}

async fn deploy_safe(
    agent_signed: &RootProvider,
    reader: &RootProvider,
    store: &qs::Store,
    owner: Address,
    operator: Address,
) -> Address {
    let seed = orbit_mcp::onboard::deploy::SafeSeed::new(vec![owner], 1, operator).unwrap();
    let receipt = orbit_mcp::onboard::executor::perform_safe_deployment(
        agent_signed,
        reader,
        "base",
        &seed,
        &[],
    )
    .await
    .unwrap_or_else(|e| panic!("Safe deployment refused: {}", e.message));
    store.put(&receipt).unwrap();
    receipt.actual.expect("a Safe")
}

async fn assert_genuine_module(
    reader: &RootProvider,
    module: Address,
    safe: Address,
    source: &ModuleSource,
) {
    assert!(
        !reader.get_code_at(module).await.unwrap().is_empty(),
        "module {module} has code"
    );
    assert_eq!(
        mf::module_is_genuine(reader, module, safe, source).await,
        Ok(true),
        "module {module} is this Safe's genuine module"
    );
    assert!(
        orbit_mcp::chain::module::ISafe::new(safe, reader)
            .isModuleEnabled(module)
            .call()
            .await
            .unwrap(),
        "enabled on the Safe"
    );
    mf::verify_walled(reader, module).await.expect("WALLED");
}

/// A role-2 holder creates a module for `safe` straight on 0xDB29 under the
/// provider's salt rule, naming `initial_provider` as its provider.
async fn squat(reader: &RootProvider, safe: Address, salt: B256, initial_provider: Address) {
    reader
        .raw_request::<_, serde_json::Value>("anvil_impersonateAccount".into(), (ROLE_2_HOLDER,))
        .await
        .unwrap();
    h::set_balance(reader, ROLE_2_HOLDER).await;
    let data = mf::IModuleFactory::createModuleCall {
        params: mf::walled_init(safe),
        serviceParams: mf::MakinaXModuleServiceParams {
            initialProvider: initial_provider,
            initialSwapFeeRate: U256::ZERO,
        },
        salt: mf::free_deployment_salt(safe, salt),
        referralKey: B256::ZERO,
    }
    .abi_encode();
    h::send_as(reader, ROLE_2_HOLDER, mf::MAKINA_FACTORY_V2, data).await;
}

#[tokio::test]
#[ignore = "fresh isolated Base fork; requires ORBIT_E2E_RPC_BASE"]
async fn the_orbit_provider_switch_on_a_base_fork() {
    let dir = tempfile::tempdir().unwrap();
    // Nothing in this test may touch the developer's ~/.orbit.
    // SAFETY: this binary runs this one test; nothing else reads the env.
    unsafe { std::env::set_var("ORBIT_STATE_DIR", dir.path().join("global-state")) };
    let store = qs::Store::new(dir.path().join("quick-setup"));

    let fork = h::spawn_base_fork();
    let reader = h::reader(&fork);
    let agent = PrivateKeySigner::random();
    let operator = agent.address();
    let agent_signed = h::funded_signer(&fork, &reader, agent).await;
    let (provider, _) = h::orbit_provider_on_fork(&agent_signed).await;
    assert_eq!(provider, mf::ORBIT_PROVIDER);

    // The switch, as an operator would set it on a fork.
    let config_path = dir.path().join("config.toml");
    let switch = format!(
        "[mcp]\ndev_mode = true\nposition_index_db = \"{db}\"\naudit_log = \"{log}\"\n\n[packages]\ndir = \"{pk}\"\n\n[rpc_urls]\nbase = \"{rpc}\"\n\n[modules.networks.base]\nsource = \"orbit_provider\"\nprovider_override = \"{provider}\"\n",
        db = dir.path().join("index.db").display(),
        log = dir.path().join("audit.log").display(),
        pk = dir.path().join("packages").display(),
        rpc = fork.endpoint(),
    );
    let settings: orbit_mcp::settings::Settings = toml::from_str(&switch).unwrap();
    let sources = settings.module_sources().expect("the switch resolves");
    let orbit = ModuleSource::OrbitProvider {
        provider,
        factory: mf::MAKINA_FACTORY_V2,
    };
    assert_eq!(sources.source_for(8453), Some(orbit));
    mf::install_module_sources(sources);
    assert_eq!(mf::module_source_for_chain(8453), Some(orbit));

    // ── 1. No role 2 yet: closed, and no Safe is created. ─────────────────
    // The fork revokes any live role-2 grant (as the real admin) so the closed
    // route is proven first.
    if h::revoke_live_create_module_role(&reader, provider).await {
        eprintln!("role 2 was live on the forked chain; revoked on the fork for scenario 1");
    }
    assert_eq!(
        mf::read_creation_route(&reader, 8453).await,
        CreationRoute::ProviderClosed(mf::PROVIDER_NOT_AUTHORISED.into())
    );
    let owner1 = PrivateKeySigner::random();
    let seed =
        orbit_mcp::onboard::deploy::SafeSeed::new(vec![owner1.address()], 1, operator).unwrap();
    let refused = orbit_mcp::onboard::executor::perform_safe_deployment(
        &agent_signed,
        &reader,
        "base",
        &seed,
        &[],
    )
    .await
    .expect_err("no Safe may be created while the provider has no role");
    assert_eq!(
        refused.kind,
        orbit_mcp::onboard::runner::StopKind::FactoryClosed
    );
    assert!(
        refused.message.contains(mf::PROVIDER_NOT_AUTHORISED),
        "{}",
        refused.message
    );
    let code = qs::factory_creation_code(&reader).await.unwrap();
    let would_be = seed.predict_pinned(&code).unwrap();
    assert!(
        reader.get_code_at(would_be).await.unwrap().is_empty(),
        "no Safe was created"
    );

    let grant = h::grant_create_module_role(&reader, provider).await;
    eprintln!("role 2: {grant:?}");
    assert_eq!(
        mf::read_creation_route(&reader, 8453).await,
        CreationRoute::Free
    );

    // ── 2. First setup, end to end. ────────────────────────────────────────
    let owner1_signed = h::funded_signer(&fork, &reader, owner1.clone()).await;
    let safe1 = deploy_safe(&agent_signed, &reader, &store, owner1.address(), operator).await;
    let (module1, creation1) = qs::planned_module_creation(&reader, safe1, None)
        .await
        .expect("planned");
    assert_eq!(
        creation1,
        ModuleCreation {
            source: orbit,
            salt: B256::ZERO
        }
    );
    let receipt1 = qs::module_in_owner_batch_receipt_for("base", module1, None, &creation1);
    store.put(&receipt1).unwrap();
    qs::module_creation_still_lands(&reader, &creation1, safe1, module1)
        .await
        .expect("lands where planned");
    assert!(
        run_owner_batch(&owner1_signed, owner1.address(), safe1, module1, &creation1).await,
        "the owner batch ran"
    );
    assert_genuine_module(&reader, module1, safe1, &orbit).await;
    assert!(
        mf::IOrbitProvider::new(provider, &reader)
            .isOrbitModule(module1)
            .call()
            .await
            .unwrap()
    );
    assert_eq!(
        qs::chain_says_after_receipt(
            &reader,
            QuickSetupState::ModuleDeployed,
            Some(&seed),
            "base",
            Some(&receipt1)
        )
        .await,
        ChainSays::Present(module1)
    );

    // ── 3. An existing Makina-factory Safe stays green. ────────────────────
    let owner2 = PrivateKeySigner::random();
    let owner2_signed = h::funded_signer(&fork, &reader, owner2.clone()).await;
    let safe2 = deploy_safe(&agent_signed, &reader, &store, owner2.address(), operator).await;
    let makina = ModuleSource::makina_for_chain(8453).unwrap();
    let module2 = qs::predicted_module_with(&reader, makina, safe2, B256::ZERO)
        .await
        .unwrap();
    let legacy = mf::IModuleFactory::createModuleFreeCall {
        params: mf::walled_init(safe2),
        salt: B256::ZERO,
        referralKey: orbit_mcp::onboard::deploy::ORBIT_REFERRAL_KEY,
    }
    .abi_encode();
    assert!(
        h::safe_exec(
            &owner2_signed,
            safe2,
            owner2.address(),
            mf::BASE_MODULE_FACTORY,
            legacy,
            0
        )
        .await
    );
    // A legacy receipt: no source, no salt.
    let old_receipt = qs::module_in_owner_batch_receipt("base", module2, None);
    assert_eq!(
        qs::recorded_module_creation(&old_receipt, 8453),
        Ok(ModuleCreation {
            source: makina,
            salt: B256::ZERO
        })
    );
    let seed2 =
        orbit_mcp::onboard::deploy::SafeSeed::new(vec![owner2.address()], 1, operator).unwrap();
    assert_eq!(
        qs::chain_says_after_receipt(
            &reader,
            QuickSetupState::ModuleDeployed,
            Some(&seed2),
            "base",
            Some(&old_receipt)
        )
        .await,
        ChainSays::Present(module2)
    );
    assert_eq!(
        mf::module_is_genuine(&reader, module2, safe2, &makina).await,
        Ok(true)
    );
    assert_eq!(
        mf::read_creation_route_for(&reader, 8453, &makina, None).await,
        CreationRoute::Free,
        "the Makina factory's route is decided exactly as before"
    );

    // ── 4. A squatter at salt 0 → salt 1. ──────────────────────────────────
    let owner3 = PrivateKeySigner::random();
    let owner3_signed = h::funded_signer(&fork, &reader, owner3.clone()).await;
    let safe3 = deploy_safe(&agent_signed, &reader, &store, owner3.address(), operator).await;
    // The squatter names OrbitProvider itself as the module's provider.
    squat(&reader, safe3, B256::ZERO, provider).await;
    let squatted = qs::predicted_module_with(&reader, orbit, safe3, B256::ZERO)
        .await
        .unwrap();
    assert!(!reader.get_code_at(squatted).await.unwrap().is_empty());
    // isOrbitModule + safe(): a direct role-2 createModule naming the provider
    // passes both, so genuineness cannot tell this squat from Orbit's module.
    let squat_reads_genuine = mf::module_is_genuine(&reader, squatted, safe3, &orbit).await;
    eprintln!("squat with provider = OrbitProvider reads genuine: {squat_reads_genuine:?}");
    // Forged (isOrbitModule + safe() match) but never switched on by the Safe,
    // so it is never this Safe's module, and no batch may enableModule it
    // without creating it in the same batch.
    let squat_enabled = orbit_mcp::chain::module::ISafe::new(safe3, &reader)
        .isModuleEnabled(squatted)
        .call()
        .await
        .map_err(|e| e.to_string());
    assert_eq!(squat_enabled, Ok(false));
    assert_eq!(
        orbit_mcp::setup::probe::recorded_orbit_module_presence(
            squat_reads_genuine.clone(),
            squat_enabled
        ),
        orbit_mcp::setup::probe::ModulePresence::Occupied
    );
    let enable_squat = makinax::ext::OwnerCall {
        to: safe3,
        sig: "enableModule(address)".into(),
        args: vec![format!("{squatted:?}")],
        summary: String::new(),
    };
    assert!(
        orbit_mcp::onboard::setup_batch::orphan_enable_refusal(
            true,
            &[enable_squat],
            &orbit_mcp::onboard::setup_batch::ModulePrediction::NotRead
        )
        .is_some()
    );
    // Whatever it reads, nothing is adopted without this Safe's receipt.
    let (module3, creation3) = qs::planned_module_creation(&reader, safe3, None)
        .await
        .expect("planned past the squat");
    assert_eq!(creation3.salt, mf::module_salt(1));
    assert_ne!(module3, squatted);
    assert!(run_owner_batch(&owner3_signed, owner3.address(), safe3, module3, &creation3).await);
    assert_genuine_module(&reader, module3, safe3, &orbit).await;

    // ── 5. Implementation changed between plan and execute. ───────────────
    let owner4 = PrivateKeySigner::random();
    let owner4_signed = h::funded_signer(&fork, &reader, owner4.clone()).await;
    let safe4 = deploy_safe(&agent_signed, &reader, &store, owner4.address(), operator).await;
    let (module4, creation4) = qs::planned_module_creation(&reader, safe4, None)
        .await
        .unwrap();
    store
        .put(&qs::module_in_owner_batch_receipt_for(
            "base", module4, None, &creation4,
        ))
        .unwrap();
    std::fs::write(
        &config_path,
        format!(
            "{switch}\n[safes.base-safe]\nchain = \"base\"\nsafe = \"{safe4}\"\nmodule = \"{}\"\n",
            module4.to_checksum(None)
        ),
    )
    .unwrap();
    let mut settings = orbit_mcp::settings::Settings::load_from(&config_path).unwrap();
    settings.state_dir = Some(dir.path().to_path_buf());
    let cfg = settings.machines["base-safe"].clone();
    let service = orbit_mcp::tools::Service::new_cli(settings).await.unwrap();
    // The re-plan runs only in the acting process.
    service.record_role(orbit_mcp::single_instance::Role::Acting {
        lock_path: dir.path().join("kit.lock"),
    });

    // Makina repoints the implementation (here: to the legacy registry's,
    // which has the same ABI).
    let legacy_registry = mf::IModuleFactory::new(mf::BASE_MODULE_FACTORY, &reader)
        .registry()
        .call()
        .await
        .unwrap();
    let new_impl = mf::IModuleImplementationRegistry::new(legacy_registry, &reader)
        .moduleImplementation()
        .call()
        .await
        .unwrap();
    reader
        .raw_request::<_, serde_json::Value>(
            "anvil_setStorageAt".into(),
            (
                h::REGISTRY_V2,
                REGISTRY_IMPL_SLOT,
                B256::left_padding_from(new_impl.as_slice()),
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        mf::IModuleImplementationRegistry::new(h::REGISTRY_V2, &reader)
            .moduleImplementation()
            .call()
            .await
            .unwrap(),
        new_impl
    );
    assert_eq!(
        qs::module_creation_still_lands(&reader, &creation4, safe4, module4).await,
        Err(mf::MODULE_UPDATED.to_string())
    );

    let replanned = service
        .replan_module_if_updated("base-safe", cfg)
        .await
        .expect("a never-executed module is planned again");
    assert_ne!(replanned.module, module4);
    let written = store
        .get("base", QuickSetupState::ModuleDeployed)
        .unwrap()
        .unwrap();
    assert_eq!(written.actual, Some(replanned.module));
    assert_eq!(
        written.detail.get(qs::MODULE_REPLANNED_FROM_KEY),
        Some(&format!("{module4:?}"))
    );
    assert!(
        std::fs::read_to_string(&config_path)
            .unwrap()
            .contains(&replanned.module.to_checksum(None))
    );
    let creation5 = qs::recorded_module_creation(&written, 8453).unwrap();
    qs::module_creation_still_lands(&reader, &creation5, safe4, replanned.module)
        .await
        .expect("the re-plan lands where it says");
    assert!(
        run_owner_batch(
            &owner4_signed,
            owner4.address(),
            safe4,
            replanned.module,
            &creation5
        )
        .await,
        "the re-planned batch ran"
    );
    assert!(
        !reader
            .get_code_at(replanned.module)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        reader.get_code_at(module4).await.unwrap().is_empty(),
        "nothing at the stale address"
    );

    // ── 6. An unenabled module with no receipt. ───────────────────────────
    // The config names a module this install never recorded (here a
    // role-2 holder's, at salt 0). Not a dead end: planned again at the
    // next salt, the old address watched, and the batch lands.
    let owner6 = PrivateKeySigner::random();
    let owner6_signed = h::funded_signer(&fork, &reader, owner6.clone()).await;
    let safe6 = deploy_safe(&agent_signed, &reader, &store, owner6.address(), operator).await;
    squat(&reader, safe6, B256::ZERO, provider).await;
    let unrecorded = qs::predicted_module_with(&reader, orbit, safe6, B256::ZERO)
        .await
        .unwrap();
    assert!(!reader.get_code_at(unrecorded).await.unwrap().is_empty());
    std::fs::write(
        &config_path,
        format!(
            "{switch}\n[safes.base-safe]\nchain = \"base\"\nsafe = \"{safe6}\"\nmodule = \"{}\"\n",
            unrecorded.to_checksum(None)
        ),
    )
    .unwrap();
    let state6 = dir.path().join("state6");
    let mut settings = orbit_mcp::settings::Settings::load_from(&config_path).unwrap();
    settings.state_dir = Some(state6.clone());
    let cfg6 = settings.machines["base-safe"].clone();
    let service6 = orbit_mcp::tools::Service::new_cli(settings).await.unwrap();
    service6.record_role(orbit_mcp::single_instance::Role::Acting {
        lock_path: state6.join("kit.lock"),
    });
    let replanned6 = service6
        .replan_module_if_updated("base-safe", cfg6)
        .await
        .expect("an unrecorded, unenabled module is planned again");
    assert_ne!(replanned6.module, unrecorded);
    let written6 = qs::Store::new(state6.join("quick-setup"))
        .get("base", QuickSetupState::ModuleDeployed)
        .unwrap()
        .unwrap();
    assert_eq!(written6.actual, Some(replanned6.module));
    assert_eq!(
        written6.detail.get(qs::MODULE_REPLANNED_FROM_KEY),
        Some(&format!("{unrecorded:?}"))
    );
    assert!(!written6.detail.contains_key(qs::MODULE_REPLAN_PENDING_KEY));
    let creation6 = qs::recorded_module_creation(&written6, 8453).unwrap();
    assert_eq!(creation6.salt, mf::module_salt(1));
    assert!(
        run_owner_batch(
            &owner6_signed,
            owner6.address(),
            safe6,
            replanned6.module,
            &creation6
        )
        .await,
        "the re-planned batch ran"
    );
    assert_genuine_module(&reader, replanned6.module, safe6, &orbit).await;
}
