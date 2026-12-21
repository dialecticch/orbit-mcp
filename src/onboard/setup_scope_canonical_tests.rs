//! The canonical setup identity and the five-part revision.
use super::*;
use crate::onboard::add_chain_context::{self, ReturnTo};
use crate::onboard::quick_setup::{QuickSetupInputs, QuickSetupState, Receipt, Store};

fn receipt(
    state: QuickSetupState,
    actual: Option<Address>,
    inputs: Option<QuickSetupInputs>,
) -> Receipt {
    Receipt {
        state,
        chain: "base".into(),
        actual,
        predicted: actual,
        detail: Default::default(),
        expected_owners: None,
        inputs,
    }
}

/// The current revision for adding Base from `demo` (on mainnet).
fn current_revision(settings: &Settings) -> String {
    let args = add_chain_context::Args {
        source_safe: "demo".into(),
        expected_source_safe: settings.machines["demo"].safe,
        expected_source_chain_id: 1,
        destination_chain: "base".into(),
        destination_safe: None,
        expected_destination_safe: None,
        return_to: ReturnTo::ManageNetworks,
    };
    add_chain_context::read(settings, &args).unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn add_base_from_demo(revision: Option<String>) -> SetupIdentity {
    SetupIdentity {
        source_safe: Some("demo".into()),
        context_revision: revision,
        ..Default::default()
    }
}

#[tokio::test]
async fn the_canonical_form_fills_every_check_from_config() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let settings = svc.pipeline().settings.clone();
    let revision = current_revision(&settings);
    let scope = from_canonical(
        &settings,
        "base",
        &add_base_from_demo(Some(revision.clone())),
    )
    .unwrap()
    .unwrap();
    assert_eq!(scope.source_safe.as_deref(), Some("demo"));
    assert_eq!(
        scope.expected_source_safe,
        Some(settings.machines["demo"].safe)
    );
    assert_eq!(scope.expected_source_chain_id, Some(1));
    assert_eq!(scope.expected_destination_chain_id, 8453);
    assert!(matches!(scope.return_to, Some(ReturnTo::ManageNetworks)));
    assert_eq!(scope.context_revision.as_deref(), Some(revision.as_str()));
    assert!(validate(&settings, "base", Some(&scope)).is_ok());
    // A plain first setup stays a plain first setup.
    let mut empty = settings.clone();
    empty.machines.clear();
    assert!(
        from_canonical(&empty, "base", &SetupIdentity::default())
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_five_part_revision_stands_across_steps_and_a_plan_change_offers_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let settings = svc.pipeline().settings.clone();
    let revision = current_revision(&settings);
    assert_eq!(revision.split('.').count(), 5, "{revision}");
    let scope = from_canonical(
        &settings,
        "base",
        &add_base_from_demo(Some(revision.clone())),
    )
    .unwrap()
    .unwrap();
    // The package plan changes: a retry is offered with the current revision.
    let mut plan = crate::onboard::setup_plan::default_for_chain("base").expect("base plan");
    use crate::onboard::setup_plan::ProposalTransport::{OwnerExport, SafeService};
    plan.proposal_transport = match plan.proposal_transport {
        SafeService => OwnerExport,
        OwnerExport => SafeService,
    };
    crate::onboard::setup_plan::save(&settings.state_dir(), "base", &plan).unwrap();
    let err = validate_detailed(&settings, "base", Some(&scope)).unwrap_err();
    let data = err.data.expect("structured");
    assert_eq!(data["code"], "add_chain_revision_changed", "{data}");
    assert_eq!(data["changed"]["package_selection_changed"], true);
    let mut retry = scope.clone();
    retry.context_revision = data["current_revision"].as_str().map(str::to_owned);
    assert!(validate_detailed(&settings, "base", Some(&retry)).is_ok());
    // Setup moves on: the revision the agent holds still stands.
    let before = current_revision(&settings);
    let store = Store::new(settings.state_dir().join("quick-setup"));
    store
        .put(&receipt(
            QuickSetupState::SafeDeployed,
            Some(Address::repeat_byte(0x44)),
            None,
        ))
        .unwrap();
    assert_ne!(current_revision(&settings), before, "the step moved on");
    assert!(validate_detailed(&settings, "base", Some(&retry)).is_ok());
}

/// A four-part revision is no longer read: refused on its own terms, with the read to do
/// again, never offered as a retry.
#[tokio::test]
async fn a_four_part_revision_is_no_longer_read() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let settings = svc.pipeline().settings.clone();
    let current = current_revision(&settings);
    let p: Vec<&str> = current.split('.').collect();
    let four = format!("{}.{}.{}.{}", p[0], p[1], p[2], p[4]);
    let mut scope = from_canonical(&settings, "base", &add_base_from_demo(Some(four)))
        .unwrap()
        .unwrap();
    let err = validate_detailed(&settings, "base", Some(&scope)).unwrap_err();
    let data = err.data.expect("structured");
    assert_eq!(data["code"], "add_chain_revision_outdated");
    assert!(data.get("current_revision").is_none(), "no blind retry");
    scope.context_revision = Some(current);
    assert!(validate_detailed(&settings, "base", Some(&scope)).is_ok());
}

#[tokio::test]
async fn an_add_network_write_without_a_revision_is_refused_with_the_fix() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let settings = svc.pipeline().settings.clone();
    let err = from_canonical(&settings, "base", &add_base_from_demo(None)).unwrap_err();
    assert_eq!(
        err.message,
        "Adding Base from demo needs context_revision: pass the revision from get_add_chain_context or from the last add-network answer."
    );
    let data = err.data.unwrap();
    assert_eq!(data["code"], "context_revision_required");
    assert_eq!(data["next_action"]["tool"], "get_add_chain_context");
    // The older form without a revision is refused the same way.
    let mut scope = from_canonical(
        &settings,
        "base",
        &add_base_from_demo(Some(current_revision(&settings))),
    )
    .unwrap()
    .unwrap();
    scope.context_revision = None;
    let err = validate_detailed(&settings, "base", Some(&scope)).unwrap_err();
    assert_eq!(err.data.unwrap()["code"], "context_revision_required");
}

#[tokio::test]
async fn the_source_comes_from_the_binding_once_the_destination_exists() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let mut settings = svc.pipeline().settings.clone();
    let revision = current_revision(&settings);
    let scope = from_canonical(&settings, "base", &add_base_from_demo(Some(revision)))
        .unwrap()
        .unwrap();
    let identity = validate(&settings, "base", Some(&scope)).unwrap();
    bind(&settings, &identity).unwrap();
    // The destination is deployed and configured at the same address on Base.
    let mut destination = settings.machines["demo"].clone();
    destination.chain = "base".into();
    settings
        .machines
        .insert("base-safe".into(), destination.clone());
    Store::new(settings.state_dir().join("quick-setup"))
        .put(&receipt(
            QuickSetupState::SafeDeployed,
            Some(destination.safe),
            None,
        ))
        .unwrap();
    let given = SetupIdentity {
        safe: Some("base-safe".into()),
        context_revision: Some(current_revision(&settings)),
        ..Default::default()
    };
    let scope = from_canonical(&settings, "base", &given).unwrap().unwrap();
    assert_eq!(scope.source_safe.as_deref(), Some("demo"));
    assert_eq!(scope.expected_source_chain_id, Some(1));
    assert_eq!(scope.destination_safe.as_deref(), Some("base-safe"));
    assert!(validate(&settings, "base", Some(&scope)).is_ok());
    // A stated source check is compared with the binding, in the canonical form and in the
    // older setup_scope form alike.
    let wrong_address = SetupIdentity {
        expected_source_safe: Some(Address::repeat_byte(0x77)),
        ..given.clone()
    };
    let err = from_canonical(&settings, "base", &wrong_address).unwrap_err();
    assert_eq!(err.data.unwrap()["code"], "safe_address_mismatch");
    let wrong_chain = SetupIdentity {
        expected_source_chain_id: Some(8453),
        ..given.clone()
    };
    let err = from_canonical(&settings, "base", &wrong_chain).unwrap_err();
    assert_eq!(err.data.unwrap()["code"], "safe_chain_mismatch");
    let stated = SetupIdentity {
        expected_source_safe: Some(settings.machines["demo"].safe),
        expected_source_chain_id: Some(1),
        ..given.clone()
    };
    assert!(from_canonical(&settings, "base", &stated).is_ok());
    let older = serde_json::json!({"chain": "base", "setup_scope": {
        "destination_safe": "base-safe", "expected_destination_chain_id": 8453,
        "expected_source_safe": format!("{:?}", Address::repeat_byte(0x77)),
        "context_revision": given.context_revision}});
    let n = crate::tools::identity_compat::normalize(
        || settings.clone(),
        "run_quick_setup",
        None,
        older.as_object(),
    );
    // The older shape is refused as such, whatever it says.
    assert_eq!(
        n.refusal.expect("refused").data.unwrap()["code"],
        "identity_shape_removed"
    );
    // Without the revision it is refused, never filled in.
    let err = from_canonical(
        &settings,
        "base",
        &SetupIdentity {
            safe: Some("base-safe".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(err.data.unwrap()["code"], "context_revision_required");
}

#[tokio::test]
async fn a_name_selects_a_safe_and_an_address_never_does() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let settings = svc.pipeline().settings.clone();
    let demo = settings.machines["demo"].safe;
    // A Safe on another chain, named as the destination: the source_safe hint.
    let err = from_canonical(
        &settings,
        "base",
        &SetupIdentity {
            safe: Some("demo".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(
        err.message,
        "demo is set up on Ethereum. To add Base from it, pass it as source_safe."
    );
    assert_eq!(err.data.unwrap()["args"]["source_safe"], "demo");
    // An unknown name lists the configured ones.
    let err = from_canonical(
        &settings,
        "mainnet",
        &SetupIdentity {
            safe: Some("nope".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        err.message.starts_with("No Safe named \"nope\""),
        "{}",
        err.message
    );
    assert!(err.message.contains("demo"), "{}", err.message);
    // A wrong address check refuses.
    let err = from_canonical(
        &settings,
        "mainnet",
        &SetupIdentity {
            safe: Some("demo".into()),
            expected_safe: Some(Address::repeat_byte(0x77)),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        err.message
            .starts_with("Nothing was done: the Safe named \"demo\" is at")
    );
    // An address alone never selects the Safe on its chain.
    let err = from_canonical(
        &settings,
        "mainnet",
        &SetupIdentity {
            expected_safe: Some(demo),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(err.data.unwrap()["code"], "safe_required");
    // A chain id that disagrees with the chain refuses.
    let err = from_canonical(
        &settings,
        "mainnet",
        &SetupIdentity {
            safe: Some("demo".into()),
            expected_chain_id: Some(8453),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        err.message
            .starts_with("Nothing was done: \"demo\" is set up on Ethereum (1), not Base (8453)."),
        "{}",
        err.message
    );
    // Adding a network with no source named and none bound.
    let err = from_canonical(&settings, "base", &SetupIdentity::default()).unwrap_err();
    assert_eq!(err.data.unwrap()["code"], "source_safe_required");
}

/// A Safe the owner connected on a fresh install ("I already have a Safe wallet") has no setup
/// receipts. The owner page's reads show it (so the page loads); every setup action still refuses
/// it, so no run deploys a new Safe in its place. Receipts of ANOTHER Safe on the chain are
/// refused on both, and the module check still holds.
#[tokio::test]
async fn a_connected_safe_without_setup_receipts_is_read_but_never_set_up() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let settings = svc.pipeline().settings.clone();
    let demo = settings.machines["demo"].clone();
    let scope = Scope {
        destination_safe: Some("demo".into()),
        expected_destination_safe: Some(demo.safe),
        expected_destination_chain_id: 1,
        ..Default::default()
    };
    const MISMATCH: &str =
        "Chain-keyed setup receipts do not belong to this Safe; existing state was preserved";
    let id = validate_for_read(&settings, "mainnet", Some(&scope)).unwrap();
    assert_eq!(id.address, Some(demo.safe));
    // The gate every write path (run_quick_setup, inputs, package selection) goes through.
    assert_eq!(
        validate(&settings, "mainnet", Some(&scope)).unwrap_err(),
        MISMATCH
    );

    let store = Store::new(settings.state_dir().join("quick-setup"));
    let mut other = receipt(
        QuickSetupState::SafeDeployed,
        Some(Address::repeat_byte(0x44)),
        None,
    );
    other.chain = "mainnet".into();
    store.put(&other).unwrap();
    assert_eq!(
        validate_for_read(&settings, "mainnet", Some(&scope)).unwrap_err(),
        MISMATCH
    );
    assert_eq!(
        validate(&settings, "mainnet", Some(&scope)).unwrap_err(),
        MISMATCH
    );

    let mut ours = receipt(QuickSetupState::SafeDeployed, Some(demo.safe), None);
    ours.chain = "mainnet".into();
    store.put(&ours).unwrap();
    assert!(validate(&settings, "mainnet", Some(&scope)).is_ok());
    assert!(validate_for_read(&settings, "mainnet", Some(&scope)).is_ok());
    let mut module = receipt(
        QuickSetupState::ModuleDeployed,
        Some(Address::repeat_byte(0x55)),
        None,
    );
    module.chain = "mainnet".into();
    store.put(&module).unwrap();
    for v in [
        validate(&settings, "mainnet", Some(&scope)),
        validate_for_read(&settings, "mainnet", Some(&scope)),
    ] {
        assert_eq!(
            v.unwrap_err(),
            "Destination module differs from setup receipts"
        );
    }
}
