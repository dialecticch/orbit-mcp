use crate::onboard::add_chain_context::*;
use crate::onboard::quick_setup::Receipt;
use crate::onboard::quick_setup::{QuickSetupInputs, QuickSetupState, Store};
use crate::settings::Settings;
use alloy::primitives::Address;
fn receipt(
    chain: &str,
    state: QuickSetupState,
    actual: Option<Address>,
    inputs: Option<QuickSetupInputs>,
) -> Receipt {
    Receipt {
        state,
        chain: chain.into(),
        predicted: None,
        actual,
        detail: Default::default(),
        expected_owners: None,
        inputs,
    }
}
fn args(settings: &Settings) -> Args {
    Args {
        source_safe: "demo".into(),
        expected_source_safe: settings.machines["demo"].safe,
        expected_source_chain_id: 1,
        destination_chain: "base".into(),
        destination_safe: None,
        expected_destination_safe: None,
        return_to: ReturnTo::ManageNetworks,
    }
}
#[tokio::test]
async fn add_chain_context_preserves_saved_destination_and_omits_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let service = crate::tools::tests::offline_service(dir.path()).await;
    let mut settings = service.settings();
    settings.rpc_urls.insert(
        "base".into(),
        crate::settings::Endpoints::One("https://example.invalid/private-rpc-secret".into()),
    );
    let store = Store::new(dir.path().join("quick-setup"));
    let source_safe = settings.machines["demo"].safe;
    store
        .put(&receipt(
            "mainnet",
            QuickSetupState::SafeDeployed,
            Some(source_safe),
            None,
        ))
        .unwrap();
    store
        .put(&receipt(
            "mainnet",
            QuickSetupState::CollectInputs,
            None,
            Some(QuickSetupInputs::d3_only(vec![Address::repeat_byte(3)], 1)),
        ))
        .unwrap();
    let destination_inputs =
        QuickSetupInputs::d3_only(vec![Address::repeat_byte(4), Address::repeat_byte(5)], 2);
    let input_receipt = receipt(
        "base",
        QuickSetupState::CollectInputs,
        None,
        Some(destination_inputs.clone()),
    );
    let plan = crate::onboard::setup_plan::SetupPlan {
        package_ids: vec!["dialectic/starter-kit".into()],
        proposal_transport: crate::onboard::setup_plan::ProposalTransport::OwnerExport,
    };
    crate::onboard::setup_plan::record(dir.path(), "base", &plan).unwrap();
    crate::onboard::setup_plan::mark_selection_recorded(dir.path(), "base").unwrap();
    store.put(&input_receipt).unwrap();
    let before = std::fs::read(store.path_for("base", QuickSetupState::CollectInputs)).unwrap();
    let initial = crate::onboard::surface::load_chain(dir.path());
    let ctx = read(&settings, &args(&settings)).unwrap();
    assert_eq!(ctx["source"]["owner_provenance"], "saved_receipt");
    assert_eq!(ctx["source"]["current_verified"], false);
    assert_eq!(
        ctx["destination"]["recorded_inputs"],
        serde_json::json!(destination_inputs)
    );
    assert_eq!(ctx["destination"]["setup_plan"], serde_json::json!(plan));
    assert_eq!(ctx["destination"]["selection_recorded"], true);
    assert_eq!(ctx["destination"]["rpc_status"], "configured_unverified");
    assert_eq!(
        ctx["return_to"]["source_safe"],
        serde_json::json!(source_safe)
    );
    assert!(
        !serde_json::to_string(&ctx)
            .unwrap()
            .contains("private-rpc-secret")
    );
    assert_eq!(ctx["same_address_guaranteed"], false);
    // Other wallets are recorded for the new network: not promised.
    assert!(ctx["same_address"]["expected"].is_null(), "{ctx}");
    assert_eq!(ctx["same_address"]["rule"], SAME_ADDRESS_RULE);
    assert_eq!(read(&settings, &args(&settings)).unwrap(), ctx);
    assert_eq!(
        std::fs::read(store.path_for("base", QuickSetupState::CollectInputs)).unwrap(),
        before
    );
    assert_eq!(crate::onboard::surface::load_chain(dir.path()), initial);
    let mut other_entry = args(&settings);
    other_entry.return_to = ReturnTo::OnboardingCompletion;
    let other = read(&settings, &other_entry).unwrap();
    assert_eq!(other["destination"], ctx["destination"]);
    assert_eq!(other["source"], ctx["source"]);
    assert_ne!(other["revision"], ctx["revision"]);
}
#[tokio::test]
async fn add_chain_context_refuses_stale_ambiguous_or_mismatched_scope() {
    let dir = tempfile::tempdir().unwrap();
    let service = crate::tools::tests::offline_service(dir.path()).await;
    let mut settings = service.settings();
    let mut request = args(&settings);
    request.expected_source_safe = Address::repeat_byte(9);
    assert!(read(&settings, &request).unwrap_err().contains("identity"));
    request = args(&settings);
    request.destination_chain = "ethereum".into();
    assert!(read(&settings, &request).is_err());
    let mut second = settings.machines["demo"].clone();
    second.safe = Address::repeat_byte(8);
    settings
        .machines
        .insert("other-source".into(), second.clone());
    assert!(source_name(&settings, "base", None).is_err());
    assert_eq!(
        source_name(&settings, "base", Some("demo")).unwrap(),
        Some("demo".into())
    );
    second.chain = "base".into();
    settings
        .machines
        .insert("destination".into(), second.clone());
    second.safe = Address::repeat_byte(7);
    settings.machines.insert("other-destination".into(), second);
    assert!(
        read(&settings, &args(&settings))
            .unwrap_err()
            .contains("destination_safe")
    );
    request = args(&settings);
    request.destination_safe = Some("destination".into());
    request.expected_destination_safe = Some(Address::repeat_byte(7));
    assert!(read(&settings, &request).unwrap_err().contains("identity"));
    request.expected_destination_safe = Some(Address::repeat_byte(8));
    assert_eq!(
        read(&settings, &request).unwrap()["destination"]["resume_status"],
        "already_configured"
    );
    let store = Store::new(dir.path().join("quick-setup"));
    store
        .put(&receipt(
            "base",
            QuickSetupState::SafeDeployed,
            Some(Address::repeat_byte(7)),
            None,
        ))
        .unwrap();
    assert!(read(&settings, &request).unwrap_err().contains("receipts"));
}
#[tokio::test]
async fn add_chain_context_does_not_attribute_chain_receipts_to_imported_safe() {
    let dir = tempfile::tempdir().unwrap();
    let service = crate::tools::tests::offline_service(dir.path()).await;
    let settings = service.settings();
    let store = Store::new(dir.path().join("quick-setup"));
    store
        .put(&receipt(
            "mainnet",
            QuickSetupState::CollectInputs,
            None,
            Some(QuickSetupInputs::d3_only(vec![Address::repeat_byte(3)], 1)),
        ))
        .unwrap();
    let ctx = read(&settings, &args(&settings)).unwrap();
    assert_eq!(ctx["source"]["owner_provenance"], "unavailable");
    assert!(ctx["source"]["owners"].as_array().unwrap().is_empty());
    store
        .put(&receipt(
            "mainnet",
            QuickSetupState::SafeDeployed,
            Some(Address::repeat_byte(8)),
            None,
        ))
        .unwrap();
    assert_eq!(
        read(&settings, &args(&settings)).unwrap()["source"]["owner_provenance"],
        "unavailable"
    );
    store
        .put(&receipt(
            "base",
            QuickSetupState::CollectInputs,
            None,
            Some(QuickSetupInputs::d3_only(vec![Address::repeat_byte(4)], 1)),
        ))
        .unwrap();
    std::fs::write(store.path_for("base", QuickSetupState::CollectInputs), "{").unwrap();
    assert!(
        read(&settings, &args(&settings))
            .unwrap_err()
            .contains("unreadable")
    );
}
#[tokio::test]
async fn add_chain_context_capabilities_and_saved_completion_are_not_live_readiness() {
    let dir = tempfile::tempdir().unwrap();
    let service = crate::tools::tests::offline_service(dir.path()).await;
    let settings = service.settings();
    let mut request = args(&settings);
    request.destination_chain = "hyperevm".into();
    let store = Store::new(dir.path().join("quick-setup"));
    store
        .put(&receipt(
            "hyperevm",
            QuickSetupState::SafeDeployed,
            Some(Address::repeat_byte(8)),
            None,
        ))
        .unwrap();
    store
        .put(&receipt("hyperevm", QuickSetupState::Complete, None, None))
        .unwrap();
    let ctx = read(&settings, &request).unwrap();
    assert_eq!(ctx["destination"]["capabilities"]["native_symbol"], "HYPE");
    // HyperEVM's Safe Transaction Service is verified, so add-chain offers
    // safe_service there instead of forcing owner export.
    assert_eq!(ctx["destination"]["capabilities"]["safe_service"], true);
    assert_eq!(ctx["destination"]["current_verified"], false);
    assert_eq!(ctx["destination"]["resume_status"], "saved_progress");
    request.destination_chain = "op".into();
    let ctx = read(&settings, &request).unwrap();
    assert_eq!(ctx["destination"]["capabilities"]["new_safe_setup"], false);
    assert!(!ctx["destination"]["capabilities"]["unavailable_reason"].is_null());
}

#[test]
fn a_revision_retry_is_offered_only_when_the_owners_did_not_change() {
    let c = |x: &str| format!("{}{}", "a".repeat(64), x.repeat(64));
    let before = format!("aaaaaaaa.safe_deployed.11111111.{}.0123", c("b"));
    let progressed = format!("aaaaaaaa.module_deployed.22222222.{}.4567", c("d"));
    match revision_change(Some(&before), &progressed) {
        RevisionChange::Progressed {
            from_step,
            to_step,
            plan_changed,
        } => {
            assert_eq!(from_step, "safe_deployed");
            assert_eq!(to_step, "module_deployed");
            assert!(plan_changed);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        revision_change(
            Some(&before),
            &format!("bbbbbbbb.safe_deployed.11111111.{}.0123", c("b"))
        ),
        RevisionChange::OwnersChanged
    );
    assert_eq!(
        revision_change(Some("0xlegacyhash"), &progressed),
        RevisionChange::OwnersChanged
    );
    // A four-part revision is not read.
    assert_eq!(
        revision_change(Some("aaaaaaaa.safe_deployed.11111111.0123"), &progressed),
        RevisionChange::OwnersChanged
    );
    assert_eq!(
        revision_change(None, &progressed),
        RevisionChange::OwnersChanged
    );
}

/// A five-part revision stands while the confirmed part is unchanged; a
/// four-part one never does, not even when identical. The
/// confirmed part is the non-plan hash then the plan hash, 64 hex digits each.
#[test]
fn a_five_part_revision_stands_while_the_confirmed_part_is_unchanged() {
    let (rest, plan) = ("a".repeat(64), "b".repeat(64));
    let confirmed = |r: &str, p: &str| format!("{r}{p}");
    let before = format!(
        "aaaaaaaa.safe_deployed.11111111.{}.0123",
        confirmed(&rest, &plan)
    );
    assert!(revision_accepts(&before, &before));
    let progressed = format!(
        "aaaaaaaa.module_deployed.11111111.{}.4567",
        confirmed(&rest, &plan)
    );
    assert!(revision_accepts(&before, &progressed));
    let other_rest = "c".repeat(64);
    let source_changed = format!(
        "aaaaaaaa.safe_deployed.11111111.{}.9999",
        confirmed(&other_rest, &plan)
    );
    assert!(!revision_accepts(&before, &source_changed));
    let four = "aaaaaaaa.safe_deployed.11111111.0123";
    assert!(!revision_accepts(four, four));
    assert!(!revision_accepts(four, &before));
    // Confirmed content other than the plan changed: no retry.
    assert_eq!(
        revision_change(Some(&before), &source_changed),
        RevisionChange::ContextChanged
    );
    // The plan AND other content changed: still no retry.
    let both = format!(
        "aaaaaaaa.safe_deployed.22222222.{}.9999",
        confirmed(&other_rest, &"d".repeat(64))
    );
    assert_eq!(
        revision_change(Some(&before), &both),
        RevisionChange::ContextChanged
    );
    // The plan alone changed: the retry is offered.
    let plan_only = format!(
        "aaaaaaaa.safe_deployed.22222222.{}.9999",
        confirmed(&rest, &"d".repeat(64))
    );
    assert!(matches!(
        revision_change(Some(&before), &plan_only),
        RevisionChange::Progressed {
            plan_changed: true,
            ..
        }
    ));
    // The owners changed: never a retry.
    let owners = format!(
        "bbbbbbbb.safe_deployed.11111111.{}.9999",
        confirmed(&other_rest, &plan)
    );
    assert_eq!(
        revision_change(Some(&before), &owners),
        RevisionChange::OwnersChanged
    );
}

#[tokio::test]
async fn the_context_revision_names_owners_step_and_plan() {
    let dir = tempfile::tempdir().unwrap();
    let service = crate::tools::tests::offline_service(dir.path()).await;
    let settings = service.settings();
    let store = Store::new(dir.path().join("quick-setup"));
    store
        .put(&receipt(
            "mainnet",
            QuickSetupState::SafeDeployed,
            Some(settings.machines["demo"].safe),
            None,
        ))
        .unwrap();
    let ctx = read(&settings, &args(&settings)).unwrap();
    let parts: Vec<&str> = ctx["revision"].as_str().unwrap().split('.').collect();
    assert_eq!(parts.len(), 5, "{}", ctx["revision"]);
    assert_eq!(parts[0].len(), 8);
    assert_eq!(
        parts[1], "not_started",
        "nothing recorded on the destination yet"
    );
}

/// Every address in the answer is in checksum form, and the revision is the one an earlier Orbit
/// gave for the same saved setup, which wrote them in lower case: it still stands.
#[tokio::test]
async fn every_address_is_in_checksum_form_and_an_earlier_revision_still_stands() {
    let dir = tempfile::tempdir().unwrap();
    let service = crate::tools::tests::offline_service(dir.path()).await;
    let mut settings = service.settings();
    let (safe, module) = (Address::repeat_byte(0xab), Address::repeat_byte(0xcd));
    let demo = settings.machines.get_mut("demo").unwrap();
    (demo.safe, demo.module) = (safe, module);
    let mut second = demo.clone();
    second.chain = "base".into();
    settings.machines.insert("second".into(), second);
    let store = Store::new(dir.path().join("quick-setup"));
    let inputs = || {
        Some(QuickSetupInputs::d3_only(
            vec![Address::repeat_byte(0xea), Address::repeat_byte(0xfb)],
            2,
        ))
    };
    for chain in ["mainnet", "base"] {
        for (state, actual, inputs) in [
            (QuickSetupState::CollectInputs, None, inputs()),
            (QuickSetupState::SafeDeployed, Some(safe), None),
            (QuickSetupState::ModuleDeployed, Some(module), None),
        ] {
            let mut saved = receipt(chain, state, actual, inputs);
            saved.predicted = actual;
            store.put(&saved).unwrap();
        }
    }
    let ctx = read(&settings, &args(&settings)).unwrap();

    fn addresses(v: &mut serde_json::Value, each: &mut impl FnMut(&mut String)) {
        match v {
            serde_json::Value::String(s) if s.len() == 42 && s.starts_with("0x") => each(s),
            serde_json::Value::Array(a) => a.iter_mut().for_each(|v| addresses(v, each)),
            serde_json::Value::Object(o) => o.values_mut().for_each(|v| addresses(v, each)),
            _ => {}
        }
    }
    let mut seen = 0;
    addresses(&mut ctx.clone(), &mut |s| {
        seen += 1;
        assert!(Address::parse_checksummed(&*s, None).is_ok(), "{s}: {ctx}");
    });
    // Both Safes and modules, two owners and two signers, four in the receipts, the way back and
    // the new Safe's address.
    assert_eq!(seen, 14, "{ctx}");

    let mut earlier = ctx.clone();
    earlier.as_object_mut().unwrap().remove("revision");
    // The source's owners were in checksum form before too.
    let owners = earlier["source"]["owners"].take();
    addresses(&mut earlier, &mut |s| *s = s.to_lowercase());
    earlier["source"]["owners"] = owners;
    let earlier = revision(&earlier).unwrap();
    assert_eq!(ctx["revision"], earlier.as_str());
    assert!(revision_accepts(
        &earlier,
        ctx["revision"].as_str().unwrap()
    ));
}

/// One statement, and the case each context is in.
#[test]
fn the_same_address_case_follows_who_created_the_safe_and_its_wallets() {
    let owner = Address::repeat_byte(3);
    let source = |created: bool| Source {
        machine: "demo".into(),
        chain: "base".into(),
        chain_id: 8453,
        safe: Address::repeat_byte(9),
        module: None,
        owners: if created {
            vec![owner.to_checksum(None)]
        } else {
            vec![]
        },
        threshold: created.then_some(1),
        owner_provenance: "saved_receipt",
        current_verified: false,
        deployment_receipt_matches: created,
    };
    let same = QuickSetupInputs::d3_only(vec![owner], 1);
    let other = QuickSetupInputs::d3_only(vec![owner, Address::repeat_byte(4)], 1);
    // Created by this Orbit, same wallets: the source's address, said now.
    let s = same_address(&source(true), Some(&same), None);
    assert_eq!(s.expected, Some(true));
    assert_eq!(s.address, Some(Address::repeat_byte(9)));
    // Wallets not recorded yet: it depends on them.
    let s = same_address(&source(true), None, None);
    assert_eq!(s.expected, None);
    assert!(s.note.contains("if the same owner wallets"), "{}", s.note);
    // Other wallets: never promised.
    let s = same_address(&source(true), Some(&other), None);
    assert_eq!(s.expected, None);
    assert!(s.address.is_none());
    // A Safe brought to Orbit: a different address.
    let s = same_address(&source(false), Some(&same), None);
    assert_eq!(s.expected, Some(false));
    // Already created: the fact, whichever case.
    let s = same_address(&source(false), None, Some(Address::repeat_byte(9)));
    assert_eq!(s.expected, Some(true));
    let s = same_address(&source(true), Some(&same), Some(Address::repeat_byte(7)));
    assert_eq!(s.expected, Some(false));
    assert_eq!(s.address, Some(Address::repeat_byte(7)));
}
