//! An add-network setup recorded without a setup_plan defaults to the source Safe's packages
//! that the new network offers, not to Starter Kit alone; a different plan may replace the
//! recorded one until anything is deployed or a batch exists.
use super::*;
use crate::onboard::quick_setup::{QuickSetupState, Receipt, Store};

fn installed(id: &str, chains: &[u64]) -> crate::packages::registry::InstalledPackage {
    let mut v = crate::packages::test_support::demo_manifest(id, None);
    let section = v["chains"]["8453"].take();
    v["chains"] = serde_json::json!({});
    for c in chains {
        v["chains"][c.to_string()] = section.clone();
    }
    v["verification"]["manifest_sig"] = serde_json::json!("");
    crate::packages::registry::InstalledPackage {
        package_id: id.into(),
        version: "test".into(),
        installed_at_unix: 0,
        api_key: None,
        content_hash: None,
        signed_manifest: None,
        manifest: serde_json::from_value(v).unwrap(),
    }
}

fn source_packages() -> Vec<crate::packages::registry::InstalledPackage> {
    vec![
        installed(super::super::corridor::STARTER_KIT, &[1, 8453]),
        installed(super::super::corridor::BASIC_OPS, &[8453]),
        installed("dialectic/eth-yield", &[1, 8453]),
        installed("dialectic/base-only", &[8453]),
        installed("dialectic/gas-top-up", &[1, 8453, 999]),
    ]
}

#[test]
fn an_add_network_default_copies_the_source_packages_the_new_network_offers() {
    let plan = add_network_default("mainnet", &source_packages()).unwrap();
    assert_eq!(
        plan.package_ids,
        [
            super::super::corridor::STARTER_KIT,
            "dialectic/eth-yield",
            "dialectic/gas-top-up"
        ]
    );
    // Transport keeps the default.
    assert_eq!(plan.proposal_transport, default_transport("mainnet"));
    plan.validate("mainnet").unwrap();
    // Required packages first even when the source lacks them.
    let without_kit: Vec<_> = source_packages().into_iter().skip(2).collect();
    assert_eq!(
        add_network_default("mainnet", &without_kit)
            .unwrap()
            .package_ids[0],
        super::super::corridor::STARTER_KIT
    );
    // HyperEVM has no default: an explicit plan is still required there.
    assert_eq!(add_network_default("hyperevm", &source_packages()), None);
}

#[test]
fn a_first_setup_with_no_source_keeps_starter_kit() {
    assert_eq!(
        add_network_default("mainnet", &[]),
        default_for_chain("mainnet")
    );
    assert_eq!(add_network_default("hyperevm", &[]), None);
}

fn receipt(store: &Store, state: QuickSetupState) {
    store
        .put(&Receipt {
            state,
            chain: "mainnet".into(),
            predicted: None,
            actual: None,
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        })
        .unwrap();
}

const FRESH: ReplaceFacts = ReplaceFacts {
    safe_deployed: false,
    batch_generated: false,
};

#[test]
fn a_different_plan_replaces_the_recorded_one_until_anything_is_deployed() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("quick-setup"));
    let first = default_for_chain("mainnet").unwrap();
    record_before_deploy(dir.path(), "mainnet", &first, FRESH).unwrap();
    receipt(&store, QuickSetupState::CollectInputs);
    receipt(&store, QuickSetupState::OperatorReady);
    let copied = add_network_default("mainnet", &source_packages()).unwrap();
    // Plain record still refuses; the pre-deploy record replaces.
    assert!(record(dir.path(), "mainnet", &copied).is_err());
    record_before_deploy(dir.path(), "mainnet", &copied, FRESH).unwrap();
    assert_eq!(load(dir.path(), "mainnet").unwrap(), Some(copied.clone()));
    // The same plan again is a no-op.
    record_before_deploy(dir.path(), "mainnet", &copied, FRESH).unwrap();
    // Receipts are kept.
    assert!(
        store
            .get("mainnet", QuickSetupState::CollectInputs)
            .unwrap()
            .is_some()
    );
    // A confirmed selection of the old plan no longer counts for the new one.
    record_before_deploy(dir.path(), "mainnet", &first, FRESH).unwrap();
    mark_selection_recorded(dir.path(), "mainnet").unwrap();
    record_before_deploy(dir.path(), "mainnet", &copied, FRESH).unwrap();
    assert!(!selection_recorded(dir.path(), "mainnet").unwrap());
}

#[test]
fn once_deployed_generated_sent_or_signed_a_different_plan_is_refused() {
    let first = default_for_chain("mainnet").unwrap();
    let copied = add_network_default("mainnet", &source_packages()).unwrap();
    for facts in [
        ReplaceFacts {
            safe_deployed: true,
            batch_generated: false,
        },
        ReplaceFacts {
            safe_deployed: false,
            batch_generated: true,
        },
    ] {
        let dir = tempfile::tempdir().unwrap();
        record_before_deploy(dir.path(), "mainnet", &first, FRESH).unwrap();
        let e = record_before_deploy(dir.path(), "mainnet", &copied, facts).unwrap_err();
        assert!(e.contains("different setup plan"), "{e}");
        assert_eq!(load(dir.path(), "mainnet").unwrap(), Some(first.clone()));
        // The same plan is still fine.
        record_before_deploy(dir.path(), "mainnet", &first, facts).unwrap();
    }
    for step in [
        QuickSetupState::SafeDeployed,
        QuickSetupState::ModuleDeployed,
        QuickSetupState::MandateSigned,
        QuickSetupState::BatchProposed,
        QuickSetupState::Complete,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("quick-setup"));
        record_before_deploy(dir.path(), "mainnet", &first, FRESH).unwrap();
        receipt(&store, QuickSetupState::CollectInputs);
        receipt(&store, step);
        assert!(
            record_before_deploy(dir.path(), "mainnet", &copied, FRESH).is_err(),
            "{step:?}"
        );
        assert_eq!(load(dir.path(), "mainnet").unwrap(), Some(first.clone()));
    }
}
