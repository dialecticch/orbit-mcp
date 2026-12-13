//! A Safe whose first setup finished with no permissions (its on-chain
//! root is zero and setup is complete) changes its permissions the way every
//! other Safe does. compose_root binds ONE reviewed root update whose previous
//! root is zero, finalize_root_update activates it, and it shows under the
//! owner page's Pending changes. It never goes back through the first setup
//! batch, which would repeat calls that already ran.
//!
//! What lives here is read from local files only, so both builds share it;
//! the write build's binding and finalization live in
//! `tools::finalize_setup::zero_root_update`.

use alloy::primitives::{Address, B256};
use std::path::{Path, PathBuf};

use super::quick_setup::{QuickSetupState, Store};
use super::setup_plan::{LiveSetupFacts, SetupStage, setup_stage};

/// The one reviewed-batch binding a Safe has (setup, update or owner change).
pub(crate) fn binding_path(state: &Path, machine: &str) -> PathBuf {
    state
        .join("onboarding-finalization")
        .join(format!("{}.json", hex::encode(machine)))
}

/// Whether binding bytes are a root update from no permissions: a root
/// binding whose `previous.root` is zero. Anything unreadable is not.
pub fn is_update_from_zero(bytes: &[u8]) -> bool {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return false;
    };
    // `kind` is absent on every root binding (it is serialized only when
    // it differs from "root").
    let root_kind = v.get("kind").is_none_or(|k| k == "root");
    let previous_zero = v["previous"]["root"]
        .as_str()
        .and_then(|r| r.parse::<B256>().ok())
        == Some(B256::ZERO);
    root_kind && previous_zero
}

/// The root a reviewed root UPDATE for `machine` installs while it waits for
/// finalize_root_update: a root binding with a previous root that is not yet
/// finalized, bound to this `safe` and `module` (the identity finalize itself
/// checks). Anything else (absent, unreadable, first setup, owner change,
/// finalized, another Safe or module) is `None`.
pub(crate) fn waiting_update_root(
    state: &Path,
    machine: &str,
    safe: Address,
    module: Address,
) -> Option<B256> {
    let bytes = std::fs::read(binding_path(state, machine)).ok()?;
    let v = serde_json::from_slice::<serde_json::Value>(&bytes).ok()?;
    let root_kind = v.get("kind").is_none_or(|k| k == "root");
    let has_previous = v.get("previous").is_some_and(|p| !p.is_null());
    let finalized = v
        .get("finalized")
        .and_then(|f| f.as_bool())
        .unwrap_or(false);
    let is = |field: &str, want: Address| {
        v[field].as_str().and_then(|a| a.parse::<Address>().ok()) == Some(want)
    };
    if !(root_kind && has_previous) || finalized || !is("safe", safe) || !is("module", module) {
        return None;
    }
    v["root"].as_str()?.parse::<B256>().ok()
}

/// Whether a FIRST setup batch is bound for `machine`: the binding exists and
/// is not an update from no permissions. An unreadable binding counts as
/// bound (fail closed), never as absent.
pub fn initial_binding_present(state: &Path, machine: &str) -> bool {
    match std::fs::read(binding_path(state, machine)) {
        Ok(bytes) => !is_update_from_zero(&bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

/// Whether the chain's setup receipts are THIS Safe's: quick-setup receipts
/// are keyed by chain only, and another Safe may share the chain. Only a
/// SafeDeployed receipt naming `safe` counts; anything else (absent,
/// unreadable, another or no address) is not this Safe's setup.
fn setup_is_this_safes(state: &Path, chain: &str, safe: Address) -> bool {
    let Some(key) = crate::kit_chain::network_by_key(chain).map(|n| n.key) else {
        return false;
    };
    safe != Address::ZERO
        && matches!(
            Store::new(state.join("quick-setup")).get(key, QuickSetupState::SafeDeployed),
            Ok(Some(r)) if r.actual == Some(safe)
        )
}

/// Whether a root composed now for `machine` (Safe `safe`) is a permission
/// UPDATE from no permissions rather than a first setup: no rootfile, a zero
/// live root, and THIS Safe's first setup finished (the swap-only finish),
/// whether or not an earlier update from zero is already waiting. Any
/// doubt answers `false`: the onboarding batch, which plans every missing
/// setup call, is the safe path.
pub fn update_from_zero(
    state: &Path,
    chain: &str,
    machine: &str,
    safe: Address,
    live_root_zero: bool,
    rootfile: bool,
) -> Result<bool, String> {
    if !live_root_zero || rootfile || !setup_is_this_safes(state, chain, safe) {
        return Ok(false);
    }
    let stage = setup_stage(
        state,
        chain,
        &LiveSetupFacts {
            live_root_zero: true,
            initial_binding: initial_binding_present(state, machine),
            rootfile: false,
        },
    )?;
    Ok(stage == SetupStage::CompleteWithoutRoot)
}

#[cfg(test)]
#[path = "zero_root_update_tests.rs"]
mod tests;
