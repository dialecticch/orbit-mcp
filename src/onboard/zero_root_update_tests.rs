//! Which composition is an update from no permissions, from local
//! files alone.
use super::*;
use crate::onboard::quick_setup::{QuickSetupState, Receipt, Store};

const SAFE: Address = Address::repeat_byte(0xA1);
const OTHER: Address = Address::repeat_byte(0xB2);
const MODULE: Address = Address::repeat_byte(0xC3);

fn put(state: &Path, step: QuickSetupState) {
    put_actual(state, step, None);
}

fn put_actual(state: &Path, step: QuickSetupState, actual: Option<Address>) {
    Store::new(state.join("quick-setup"))
        .put(&Receipt {
            state: step,
            chain: "mainnet".into(),
            predicted: None,
            actual,
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        })
        .unwrap();
}

fn bind(state: &Path, binding: serde_json::Value) {
    let path = binding_path(state, "demo");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_vec(&binding).unwrap()).unwrap();
}

fn zero() -> String {
    format!("{:?}", B256::ZERO)
}

#[test]
fn only_a_completed_setup_with_no_permissions_composes_an_update() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let ask =
        |live_zero, rootfile| update_from_zero(state, "mainnet", "demo", SAFE, live_zero, rootfile);
    // A brand-new Safe: setup has not finished, so this is the first setup.
    assert_eq!(ask(true, false), Ok(false));
    put(state, QuickSetupState::CollectInputs);
    put_actual(state, QuickSetupState::SafeDeployed, Some(SAFE));
    assert_eq!(ask(true, false), Ok(false));
    // The first setup's owner batch landed with no root: an update.
    put(state, QuickSetupState::BatchProposed);
    assert_eq!(ask(true, false), Ok(true));
    // A live root or a configured rootfile is the ordinary rotation.
    assert_eq!(ask(false, false), Ok(false));
    assert_eq!(ask(true, true), Ok(false));
    // A waiting update from zero is still one; a re-compose replaces it.
    bind(
        state,
        serde_json::json!({"previous": {"source": "", "root": zero(),
        "file_hash": zero()}}),
    );
    assert!(!initial_binding_present(state, "demo"));
    assert_eq!(ask(true, false), Ok(true));
    // A first-setup batch waiting for the owner is not.
    bind(state, serde_json::json!({"previous": null}));
    assert!(initial_binding_present(state, "demo"));
    assert_eq!(ask(true, false), Ok(false));
    // Neither is an owner change, nor anything unreadable (fail closed).
    bind(
        state,
        serde_json::json!({"kind": "owner_change", "previous": {"root": zero()}}),
    );
    assert!(initial_binding_present(state, "demo"));
    std::fs::write(binding_path(state, "demo"), b"{").unwrap();
    assert!(initial_binding_present(state, "demo"));
    assert_eq!(ask(true, false), Ok(false));
}

#[test]
fn an_update_with_a_real_previous_root_is_not_one_from_zero() {
    let previous = format!("{:?}", B256::repeat_byte(1));
    assert!(!is_update_from_zero(
        &serde_json::to_vec(&serde_json::json!({"previous": {"root": previous}})).unwrap()
    ));
    assert!(!is_update_from_zero(b"{}"));
}

/// Chain-keyed receipts of another Safe on the same chain never
/// make this Safe an update; nor does a receipt that names no Safe.
#[test]
fn another_safes_receipts_keep_the_onboarding_path() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    put_actual(state, QuickSetupState::SafeDeployed, Some(OTHER));
    put(state, QuickSetupState::BatchProposed);
    // OTHER finished; SAFE never set up.
    assert_eq!(
        update_from_zero(state, "mainnet", "demo", SAFE, true, false),
        Ok(false)
    );
    assert_eq!(
        update_from_zero(state, "mainnet", "other", OTHER, true, false),
        Ok(true)
    );
    put_actual(state, QuickSetupState::SafeDeployed, None);
    assert_eq!(
        update_from_zero(state, "mainnet", "other", OTHER, true, false),
        Ok(false)
    );
    assert_eq!(
        update_from_zero(state, "mainnet", "x", Address::ZERO, true, false),
        Ok(false)
    );
}

/// Only an unfinalized root UPDATE (a previous root is set) names the root it
/// installs; a first setup, an owner change, a finalized update or no binding
/// names none (#75).
#[test]
fn only_an_unfinalized_root_update_names_its_waiting_root() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let new = B256::repeat_byte(0x22);
    let prev = B256::repeat_byte(0x11);
    assert_eq!(waiting_update_root(state, "demo", SAFE, MODULE), None);

    bind(
        state,
        serde_json::json!({ "safe": SAFE, "module": MODULE, "root": new, "previous": { "root": prev }, "finalized": false }),
    );
    assert_eq!(waiting_update_root(state, "demo", SAFE, MODULE), Some(new));
    // Another Safe's or another module's update is not this one's to finalize.
    assert_eq!(waiting_update_root(state, "demo", OTHER, MODULE), None);
    assert_eq!(waiting_update_root(state, "demo", SAFE, OTHER), None);

    bind(
        state,
        serde_json::json!({ "safe": SAFE, "module": MODULE, "root": new, "previous": { "root": prev }, "finalized": true }),
    );
    assert_eq!(waiting_update_root(state, "demo", SAFE, MODULE), None);

    bind(
        state,
        serde_json::json!({ "safe": SAFE, "module": MODULE, "root": new, "previous": null, "finalized": false }),
    );
    assert_eq!(waiting_update_root(state, "demo", SAFE, MODULE), None);

    bind(
        state,
        serde_json::json!({ "safe": SAFE, "module": MODULE, "root": new, "previous": { "root": prev }, "finalized": false, "kind": "owner_change" }),
    );
    assert_eq!(waiting_update_root(state, "demo", SAFE, MODULE), None);
}
