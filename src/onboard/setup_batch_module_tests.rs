//! The owner's setup batch creates the module first, because the agent key is never an owner and
//! so never sends through the Safe.
use super::*;
use crate::setup::requirements::tests_support::demo_settings;

fn cfg() -> MachineConfig {
    demo_settings(false).machines["demo"].clone()
}

fn creation() -> ModuleCreation {
    ModuleCreation::makina(crate::chain::chain_id_for(&cfg().chain).unwrap()).unwrap()
}

fn operator() -> Requirement {
    Requirement::OperatorAuthorized {
        operator: "0x28C6c06298d514Db089934071355E5743bf21d60"
            .parse()
            .unwrap(),
    }
}

fn plan(
    route: crate::chain::module_factory::CreationRoute,
    pairs: &[(Requirement, CheckStatus)],
) -> PlannedCalls {
    plan_with(
        route,
        pairs,
        &ModulePrediction::Read {
            predicted: cfg().module,
            code_empty: true,
            creation: creation(),
        },
    )
}

fn plan_with(
    route: crate::chain::module_factory::CreationRoute,
    pairs: &[(Requirement, CheckStatus)],
    prediction: &ModulePrediction,
) -> PlannedCalls {
    plan_calls(
        "demo",
        &cfg(),
        Some(false),
        None,
        None,
        pairs,
        &Default::default(),
        false,
        &[],
        &Default::default(),
        &Default::default(),
        &route,
        prediction,
    )
}

/// The calldata is byte-identical to the typed `sol!` encoding of the same call; wrong calldata
/// here creates a module nobody controls.
#[test]
fn the_creation_call_is_the_typed_encoding_byte_for_byte() {
    use crate::chain::module_factory as mf;
    use alloy::sol_types::SolCall;
    let c = cfg();
    let call = module_creation_call("demo", &c, c.module, &creation()).unwrap();
    let chain_id = crate::chain::chain_id_for(&c.chain).unwrap();
    assert_eq!(call.to, mf::measured_factory_for_chain(chain_id).unwrap());
    let (batch, _) = crate::owner_tx::build_batch("t", "t", chain_id, c.safe, 0, &[call]).unwrap();
    let encoded = serde_json::to_value(&batch).unwrap()["transactions"][0]["data"]
        .as_str()
        .unwrap()
        .to_string();
    let typed = mf::IModuleFactory::createModuleFreeCall {
        params: mf::walled_init(c.safe),
        salt: crate::onboard::deploy::QUICK_SETUP_MODULE_SALT,
        referralKey: crate::onboard::deploy::ORBIT_REFERRAL_KEY,
    }
    .abi_encode();
    assert_eq!(encoded, format!("0x{}", alloy::hex::encode(typed)));
}

/// A Safe with no module, the free route open: the batch creates it, then enables and configures
/// it, and what couldn't be read on a module that doesn't exist yet is planned as missing.
#[test]
fn a_safe_without_a_module_gets_it_created_first_in_the_same_batch() {
    let plan = plan(
        crate::chain::module_factory::CreationRoute::Free,
        &[
            (Requirement::ModuleExists, CheckStatus::Missing),
            (operator(), CheckStatus::Unverified),
        ],
    );
    let sigs: Vec<&str> = plan.calls.iter().map(|c| c.sig.as_str()).collect();
    assert_eq!(sigs[0], CREATE_MODULE_FREE_SIG, "{sigs:?}");
    assert_eq!(sigs[1], "enableModule(address)", "{sigs:?}");
    assert!(sigs.contains(&"addOperator(address)"), "{sigs:?}");
    assert!(plan.covered.contains(&Requirement::ModuleExists));
    assert!(
        !plan.notes.iter().any(|n| n.contains("no MakinaX module")),
        "{:?}",
        plan.notes
    );
}

/// The route closed or unknown: no creation call, and the existing plain note says why.
#[test]
fn a_closed_or_unknown_route_creates_nothing() {
    for route in [
        crate::chain::module_factory::CreationRoute::Restricted,
        crate::chain::module_factory::CreationRoute::Unasked("x".into()),
    ] {
        let plan = plan(route, &[(Requirement::ModuleExists, CheckStatus::Missing)]);
        assert!(
            !plan.calls.iter().any(|c| c.sig == CREATE_MODULE_FREE_SIG),
            "{:?}",
            plan.calls
        );
    }
}

/// A module that exists is never created again.
#[test]
fn an_existing_module_is_never_created_again() {
    let plan = plan(
        crate::chain::module_factory::CreationRoute::Free,
        &[(Requirement::ModuleExists, CheckStatus::Ok)],
    );
    assert!(!plan.calls.iter().any(|c| c.sig == CREATE_MODULE_FREE_SIG));
}

/// Nothing is enabled at an address this batch didn't create. Each case refuses the whole batch:
/// no calls at all, so no `enableModule`, and the reason is said.
fn refused(
    prediction: ModulePrediction,
    route: crate::chain::module_factory::CreationRoute,
) -> PlannedCalls {
    plan_with(
        route,
        &[
            (Requirement::ModuleExists, CheckStatus::Missing),
            (operator(), CheckStatus::Unverified),
        ],
        &prediction,
    )
}

#[test]
fn a_foreign_contract_at_the_module_address_refuses_the_batch() {
    let p = refused(
        ModulePrediction::Read {
            predicted: cfg().module,
            code_empty: false,
            creation: creation(),
        },
        crate::chain::module_factory::CreationRoute::Free,
    );
    assert!(p.calls.is_empty(), "{:?}", p.calls);
    assert!(
        p.module_refusal
            .as_deref()
            .is_some_and(|r| r.contains("already a contract"))
    );
}

#[test]
fn a_configured_module_that_isnt_the_predicted_one_refuses_the_batch() {
    let p = refused(
        ModulePrediction::Read {
            predicted: alloy::primitives::Address::repeat_byte(0x77),
            code_empty: true,
            creation: creation(),
        },
        crate::chain::module_factory::CreationRoute::Free,
    );
    assert!(p.calls.is_empty(), "{:?}", p.calls);
    assert!(
        p.module_refusal
            .as_deref()
            .is_some_and(|r| r.contains("isn't the module this Safe creates"))
    );
}

#[test]
fn an_unreadable_prediction_refuses_the_batch() {
    let p = refused(
        ModulePrediction::Unreadable("registry() reverted".into()),
        crate::chain::module_factory::CreationRoute::Free,
    );
    assert!(p.calls.is_empty());
    assert!(
        p.module_refusal
            .as_deref()
            .is_some_and(|r| r.contains("couldn't be read"))
    );
}

#[test]
fn a_closed_route_refuses_rather_than_enabling_an_empty_address() {
    let p = refused(
        ModulePrediction::Read {
            predicted: cfg().module,
            code_empty: true,
            creation: creation(),
        },
        crate::chain::module_factory::CreationRoute::Restricted,
    );
    assert!(p.calls.is_empty());
    assert!(p.module_refusal.is_some());
}

/// A provider route that couldn't be read, holds other code or isn't authorised never yields a
/// creation call from any source: unreadable is a wait, and each closed route names what the
/// person can do.
#[test]
fn an_unchecked_or_closed_provider_route_waits_or_refuses_and_never_creates() {
    use crate::chain::module_factory as mf;
    let orbit = ModuleCreation {
        source: mf::ModuleSource::OrbitProvider {
            provider: mf::ORBIT_PROVIDER,
            factory: mf::MAKINA_FACTORY_V2,
        },
        salt: alloy::primitives::B256::ZERO,
    };
    let plan = |route: mf::CreationRoute| {
        refused(
            ModulePrediction::Read {
                predicted: cfg().module,
                code_empty: true,
                creation: orbit,
            },
            route,
        )
    };
    let unreachable = mf::provider_route(
        Err("connection refused".into()),
        Some(mf::ORBIT_PROVIDER_CODE_HASH),
        Ok(mf::MAKINA_FACTORY_V2),
        Ok((true, 0)),
    );
    let wrong_code = mf::provider_route(
        Ok(Some(alloy::primitives::B256::repeat_byte(0x11))),
        Some(mf::ORBIT_PROVIDER_CODE_HASH),
        Ok(mf::MAKINA_FACTORY_V2),
        Ok((true, 0)),
    );
    let not_authorised = mf::provider_route(
        Ok(Some(mf::ORBIT_PROVIDER_CODE_HASH)),
        Some(mf::ORBIT_PROVIDER_CODE_HASH),
        Ok(mf::MAKINA_FACTORY_V2),
        Ok((false, 0)),
    );
    for (route, code, says) in [
        (
            unreachable,
            "module_route_unchecked",
            "try again in a moment",
        ),
        (
            wrong_code,
            "module_provider_closed",
            "Update Orbit, then try again.",
        ),
        (not_authorised, "module_provider_closed", "try again later."),
    ] {
        let p = plan(route.clone());
        assert!(p.calls.is_empty(), "{route:?}: {:?}", p.calls);
        let refusal = p.module_refusal.clone().expect("refused");
        assert!(refusal.contains(says), "{route:?}: {refusal}");
        assert!(refusal.contains("nothing was prepared"), "{refusal}");
        assert_eq!(p.refusal_code(), code, "{refusal}");
    }
    // Non-vacuity: the same prediction on an open route creates through the provider.
    let open = plan(mf::CreationRoute::Free);
    assert_eq!(open.module_refusal, None);
    assert_eq!(open.calls[0].to, mf::ORBIT_PROVIDER);
}

/// A module check the connection cut short, before anything is prepared, says that trying again can
/// help, so the owner page goes on by itself. An answer the network gave never does.
#[test]
fn a_cut_module_read_says_retry_and_a_real_answer_does_not() {
    use crate::chain::module_factory::CreationRoute;
    use crate::indexer::event_sync::is_failed_connection;
    let missing = [(Requirement::ModuleExists, CheckStatus::Missing)];
    let unread = |why: &str| {
        plan_with(
            CreationRoute::Free,
            &missing,
            &ModulePrediction::Unreadable(why.into()),
        )
    };
    let unasked = |why: &str| plan(CreationRoute::Unasked(why.into()), &missing);
    let retryable = serde_json::json!({"code": "module_creation_unverified", "retry": true});
    for cut in [
        "could not read registry.moduleImplementation(): error sending request for url (http://127.0.0.1:1/)",
        "could not read factory.registry(): HTTP error 429 with body: rate limited",
        "could not read the module provider's predict(): request timed out",
        "could not read registry.moduleImplementation(): error decoding response body",
    ] {
        for p in [unread(cut), unasked(cut)] {
            assert!(p.calls.is_empty(), "{cut}: {:?}", p.calls);
            assert_eq!(p.refusal_data(is_failed_connection), retryable, "{cut}");
        }
    }
    for answer in [
        "the module provider predicts 0x01 for this Safe, but Orbit predicts 0x02",
        "could not read registry.moduleImplementation(): execution reverted",
    ] {
        assert_eq!(
            unread(answer).refusal_data(is_failed_connection),
            serde_json::json!({"code": "module_not_as_predicted"}),
            "{answer}"
        );
        assert_eq!(
            unasked(answer).refusal_data(is_failed_connection),
            serde_json::json!({"code": "module_route_unchecked"}),
            "{answer}"
        );
    }
    // A closed route is an answer, whatever words are in it.
    assert!(
        plan(CreationRoute::Restricted, &missing).refusal_data(is_failed_connection)["retry"]
            .is_null(),
        "closed"
    );
}

/// Without a live read (the compose paths) the batch never creates one.
#[test]
fn not_read_never_creates() {
    let p = plan_with(
        crate::chain::module_factory::CreationRoute::Free,
        &[(Requirement::ModuleExists, CheckStatus::Missing)],
        &ModulePrediction::NotRead,
    );
    assert!(!p.calls.iter().any(|c| c.sig == CREATE_MODULE_FREE_SIG));
    assert!(p.module_refusal.is_none());
}

/// The summary the owner reads names the address being created.
#[test]
fn the_summary_names_the_created_address() {
    let p = plan(
        crate::chain::module_factory::CreationRoute::Free,
        &[(Requirement::ModuleExists, CheckStatus::Missing)],
    );
    let create = p
        .calls
        .iter()
        .find(|c| c.sig == CREATE_MODULE_FREE_SIG)
        .unwrap();
    assert!(
        create.summary.contains(&format!("at {:?}", cfg().module)),
        "{}",
        create.summary
    );
}

/// The generate path refuses to deliver a module-creating batch the fork didn't verify, and reads
/// the prediction live before planning.
#[test]
fn generation_reads_the_prediction_and_never_delivers_an_unverified_creation() {
    const SRC: &str = include_str!("../tools/onboard_tools.rs");
    let read = SRC
        .find("self.module_prediction_if_missing(&cfg, &pairs).await")
        .expect("live read");
    let plan = SRC[read..]
        .find("crate::onboard::plan_calls(")
        .expect("then the plan")
        + read;
    assert!(read < plan);
    // The refusal's code comes from the plan, which names this one for a
    // module refusal (and `bridge_lanes_unverified` for unverified lanes).
    assert!(SRC.contains("plan.refusal_data("));
    assert!(include_str!("setup_batch.rs").contains("\"module_not_as_predicted\""));
    assert!(SRC.contains("\"module_creation_unverified\""));
    // Composition never reads a creating prediction (tools::tests guard
    // `composition_never_plans_a_module_creation`); it proves on the fork.
    let compose = include_str!("../tools/compose_tools.rs");
    assert!(!compose.contains("ModulePrediction::Read"));
}

/// Composition's proof prelude for a module created on the fork only: the
/// fresh module's requirements are planned (an unread operator is missing),
/// but no creation call, ever.
#[test]
fn fresh_for_proof_plans_the_module_but_never_creates_it() {
    let p = plan_with(
        crate::chain::module_factory::CreationRoute::Free,
        &[
            (Requirement::ModuleExists, CheckStatus::Missing),
            (operator(), CheckStatus::Unverified),
        ],
        &ModulePrediction::FreshForProof,
    );
    assert!(p.module_refusal.is_none());
    let sigs: Vec<&str> = p.calls.iter().map(|c| c.sig.as_str()).collect();
    assert!(!sigs.contains(&CREATE_MODULE_FREE_SIG), "{sigs:?}");
    assert!(sigs.contains(&"addOperator(address)"), "{sigs:?}");
}

/// Under `source = "makina"` the creation call uses the legacy factory, salt 0, byte for byte.
#[test]
fn under_the_makina_setting_the_creation_call_is_unchanged() {
    let c = cfg();
    let chain_id = crate::chain::chain_id_for(&c.chain).unwrap();
    let mut settings = demo_settings(false);
    settings.modules.source = crate::chain::module_factory::ModuleSourceSetting::Makina;
    let source = settings
        .module_sources()
        .unwrap()
        .source_for(chain_id)
        .unwrap();
    let creation = ModuleCreation {
        source,
        salt: crate::onboard::deploy::QUICK_SETUP_MODULE_SALT,
    };
    assert_eq!(creation, self::creation());
    let call = module_creation_call("demo", &c, c.module, &creation).unwrap();
    assert_eq!(
        call.to,
        "0x6d4131Ca2c0417D29760D2e860dE62D432C3F5eB"
            .parse::<alloy::primitives::Address>()
            .unwrap()
    );
    assert_eq!(call.sig, CREATE_MODULE_FREE_SIG);
    assert_eq!(
        call.args,
        vec![
            format!(
                "({:?},2,0x0000000000000000000000000000000000000000000000000000000000000000,0,0,0,0,0)",
                c.safe
            ),
            "0x0000000000000000000000000000000000000000000000000000000000000000".to_string(),
            "0x6469616c65637469632d6f726269740000000000000000000000000000000000".to_string(),
        ]
    );
    assert_eq!(
        call.summary,
        format!(
            "ModuleFactory.createModuleFree — create this Safe's module at {:?}, walled, owned by the Safe — source: machines.demo.safe",
            c.module
        )
    );
}

/// An OrbitProvider source changes the target and the call: the provider's two-argument
/// `createModuleFree` (init, salt) under its own selector; no referral key, in the arguments or
/// in the summary.
#[test]
fn the_orbit_provider_source_calls_the_two_argument_create_module_free() {
    use crate::chain::module_factory as mf;
    use alloy::sol_types::SolCall;
    let c = cfg();
    let chain_id = crate::chain::chain_id_for(&c.chain).unwrap();
    let provider = alloy::primitives::Address::repeat_byte(0xF0);
    let orbit = ModuleCreation {
        source: mf::ModuleSource::OrbitProvider {
            provider,
            factory: mf::MAKINA_FACTORY_V2,
        },
        salt: alloy::primitives::B256::repeat_byte(0x03),
    };
    let theirs = module_creation_call("demo", &c, c.module, &orbit).unwrap();
    let ours = module_creation_call("demo", &c, c.module, &creation()).unwrap();
    assert_eq!(theirs.to, provider);
    assert_eq!(theirs.sig, ORBIT_PROVIDER_CREATE_MODULE_FREE_SIG);
    assert!(is_module_creation(&theirs.sig));
    assert_eq!(theirs.args.len(), 2, "{:?}", theirs.args);
    assert_eq!(theirs.args[0], ours.args[0], "same walled init");
    assert_eq!(theirs.args[1], format!("{:?}", orbit.salt));
    let referral = format!("{:?}", crate::onboard::deploy::ORBIT_REFERRAL_KEY);
    assert!(!theirs.args.contains(&referral), "{:?}", theirs.args);
    assert_eq!(
        theirs.summary,
        format!(
            "OrbitProvider.createModuleFree — create this Safe's module at {:?}, walled, owned by the Safe — source: machines.demo.safe",
            c.module
        )
    );
    assert!(!theirs.summary.to_lowercase().contains("referral"));
    let (batch, _) =
        crate::owner_tx::build_batch("t", "t", chain_id, c.safe, 0, &[theirs]).unwrap();
    let encoded = serde_json::to_value(&batch).unwrap()["transactions"][0]["data"]
        .as_str()
        .unwrap()
        .to_string();
    let typed = mf::IOrbitProvider::createModuleFreeCall {
        params: mf::walled_init(c.safe),
        salt: orbit.salt,
    }
    .abi_encode();
    assert_eq!(encoded, format!("0x{}", alloy::hex::encode(&typed)));
    assert_eq!(typed[..4], mf::ORBIT_PROVIDER_CREATE_MODULE_FREE_SELECTOR);
    assert_eq!(
        typed.len(),
        4 + 32 * 9,
        "init (8 words) + salt, nothing else"
    );
    assert_ne!(
        mf::IOrbitProvider::createModuleFreeCall::SELECTOR,
        mf::IModuleFactory::createModuleFreeCall::SELECTOR
    );
}

/// The Makina factory's creation calldata is pinned word by word here, not through the `sol!`
/// binding, so a binding change cannot move it silently.
#[test]
fn the_makina_creation_calldata_is_v018_byte_for_byte() {
    let c = cfg();
    let chain_id = crate::chain::chain_id_for(&c.chain).unwrap();
    let call = module_creation_call("demo", &c, c.module, &creation()).unwrap();
    assert_eq!(call.sig, CREATE_MODULE_FREE_SIG);
    let (batch, _) = crate::owner_tx::build_batch("t", "t", chain_id, c.safe, 0, &[call]).unwrap();
    let encoded = serde_json::to_value(&batch).unwrap()["transactions"][0]["data"]
        .as_str()
        .unwrap()
        .to_string();
    let zero = "0".repeat(64);
    let expected = format!(
        "0x46b4265c{:0>64}{:0>64}{zero}{zero}{zero}{zero}{zero}{zero}{zero}{}",
        alloy::hex::encode(c.safe),
        "2",
        "6469616c65637469632d6f726269740000000000000000000000000000000000",
    );
    assert_eq!(encoded, expected);
}
