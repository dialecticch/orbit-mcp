//! The "no mandate yet" corridor exemption, and the durable record that ends it.
//!
//! Swaps, harvests and approve/transfer ops may run without a mandate only on
//! a fleet that has never had one. A transfer out of the Safe is one of them
//! only when it pays this install's own operator or guardian (a gas top-up);
//! to any other recipient it needs signed limits, like a venue action. Once any mandate has governed, a document
//! that is missing, unreadable or refused means "policy unknown", and every
//! policy-bound action refuses until the owner re-signs or restores it.

use std::path::{Path, PathBuf};

use crate::{
    error::{Error, Result},
    policy::MandateRegistry,
};

/// Written beside a mandate document the first time one governs. Orbit never
/// removes it: rollback and re-signing leave it in place.
pub const MARKER_FILE: &str = "ever-governed.toml";

pub fn marker_beside(doc: &Path) -> PathBuf {
    doc.with_file_name(MARKER_FILE)
}

/// Record that the mandate document at `doc` governs. Idempotent; a write
/// failure is logged, because the document beside it already proves the fact.
pub fn record_beside(doc: &Path) {
    let marker = marker_beside(doc);
    match std::fs::symlink_metadata(&marker) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        _ => return,
    }
    let body = format!(
        "# A mandate has governed this Orbit. Written once, never removed by Orbit.\n\
         # While this file exists, actions never run without a loaded mandate.\n\
         first_recorded_unix = {}\n",
        chrono::Utc::now().timestamp()
    );
    if let Err(e) = crate::perms::write_private(&marker, body.as_bytes()) {
        tracing::warn!(error = %e, path = %marker.display(), "could not record that a mandate governs");
    }
}

/// What a path on disk says, without collapsing "could not look" into "absent".
enum Presence {
    Absent,
    Present,
    Unknown,
}

fn presence(path: &Path) -> Presence {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Presence::Present,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Presence::Absent,
        Err(_) => Presence::Unknown,
    }
}

/// Why the no-mandate corridor is closed, in the owner's terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// Limits are on this Orbit but cannot be loaded (or cannot be checked).
    Unloadable,
    /// Another Safe has signed limits; this one is not covered yet.
    SafeNotCovered,
    /// Limits governed once and were removed.
    Removed,
}

/// The plain refusal for each case. Every one starts "Nothing was sent." and
/// sends the owner to sign again, in chat or on the owner page.
pub fn refusal(why: Closed) -> Error {
    let (rule, explanation, remediation) = match why {
        Closed::Unloadable => (
            "mandate.unavailable",
            "Nothing was sent. Your signed limits are on this Orbit, but they can't be loaded \
             right now, so the agent can't swap, harvest or move funds.",
            "Ask the owner to sign the limits again, in chat or on the owner page, or restore \
             the ones that were in place.",
        ),
        Closed::SafeNotCovered => (
            "mandate.safe_not_covered",
            "Nothing was sent. Your signed limits don't cover this Safe yet. Once limits have \
             been signed, every Safe needs them before the agent can swap or harvest.",
            "Ask the owner to sign limits that include this Safe, in chat or on the owner page.",
        ),
        Closed::Removed => (
            "mandate.removed",
            "Nothing was sent. The signed limits for this Orbit were removed. Once limits have \
             been signed, every Safe needs them before the agent can swap or harvest.",
            "Ask the owner to sign new limits, in chat or on the owner page.",
        ),
    };
    Error::PolicyDenied {
        rule: rule.into(),
        explanation: explanation.into(),
        remediation: Some(remediation.into()),
    }
}

/// `Ok(())` only when no mandate document exists and none has ever governed
/// this fleet. Anything else, including a path that cannot be checked, is the
/// refusal for `machine`, naming which case it is.
pub fn corridor_exemption(mandates: &MandateRegistry, machine: &str) -> Result<()> {
    let (global, floor, slots) = mandates.governance_paths();
    let docs: Vec<&Path> = std::iter::once(global.as_path())
        .chain(std::iter::once(floor.as_path()))
        .chain(slots.iter().map(|(_, p)| p.as_path()))
        .collect();
    let markers: Vec<PathBuf> = docs.iter().map(|d| marker_beside(d)).collect();
    let all: Vec<&Path> = docs
        .iter()
        .copied()
        .chain(markers.iter().map(PathBuf::as_path))
        .collect();
    if all.iter().any(|p| matches!(presence(p), Presence::Unknown)) {
        return Err(refusal(Closed::Unloadable));
    }
    let present = |p: &Path| matches!(presence(p), Presence::Present);
    // The fleet document, or this Safe's own, is there and did not load.
    let own = slots.iter().any(|(name, p)| name == machine && present(p));
    if present(&global) || own {
        return Err(refusal(Closed::Unloadable));
    }
    if slots.iter().any(|(name, p)| name != machine && present(p)) {
        return Err(refusal(Closed::SafeNotCovered));
    }
    if present(&floor) || markers.iter().any(|m| present(m)) {
        return Err(refusal(Closed::Removed));
    }
    Ok(())
}

/// True only when no limits document of any kind is on this Orbit and none ever
/// governed it (no G1 document, no version floor, no per-chain document, no
/// ever-governed marker). Anything Orbit can't check counts as governed (fail
/// closed).
pub fn never_governed(mandates: &MandateRegistry) -> bool {
    let (global, floor, slots) = mandates.governance_paths();
    let docs: Vec<PathBuf> = std::iter::once(global)
        .chain(std::iter::once(floor))
        .chain(slots.into_iter().map(|(_, p)| p))
        .collect();
    docs.iter()
        .flat_map(|d| [d.clone(), marker_beside(d)])
        .all(|p| matches!(presence(&p), Presence::Absent))
}

/// The exemption check every path uses. `Ok(true)`: a corridor action on a fleet no
/// mandate ever governed. `Ok(false)`: not a corridor action on such a fleet, so a
/// mandate is required. `Err`: any action on a fleet that had one, or whose history
/// cannot be read; the plain refusal names which case it is.
fn exempt(mandates: &MandateRegistry, machine: &str, corridor: bool) -> Result<bool> {
    corridor_exemption(mandates, machine)?;
    Ok(corridor)
}

/// What the exemption reads about the action's leaf: the leaf itself as loaded from the
/// Safe's root, and this install's own operator and guardian keys for that Safe.
pub struct Leaf<'a> {
    pub leaf: Option<&'a crate::instructions::Action>,
    pub own_keys: Vec<alloy::primitives::Address>,
}

impl<'a> Leaf<'a> {
    pub fn of(
        lib: Option<&'a crate::instructions::InstructionLibrary>,
        action: Option<&str>,
        cfg: Option<&crate::settings::MachineConfig>,
        state_dir: &Path,
        signer: Option<alloy::primitives::Address>,
    ) -> Self {
        Self {
            leaf: lib.zip(action).and_then(|(l, a)| l.get(a).ok()),
            own_keys: cfg
                .map(|c| crate::onboard::corridor::own_keys(c, state_dir, signer))
                .unwrap_or_default(),
        }
    }

    /// A transfer out of the Safe to anyone but its own operator or guardian is never a
    /// corridor action: it runs only within signed limits.
    fn pays_outside(&self, action: Option<&str>) -> bool {
        action.is_some_and(|a| crate::onboard::corridor::pays_outside(a, self.leaf, &self.own_keys))
    }
}

/// The qualified action a call names, if it names one.
pub fn call_action(call: &crate::writes::build::CallSpec) -> Option<&str> {
    use crate::writes::build::CallSpec;
    match call {
        CallSpec::ManagePosition { mgmt_action, .. } => Some(mgmt_action.as_str()),
        CallSpec::Harvest { action, .. } => Some(action.as_str()),
        _ => None,
    }
}

/// [`exempt`] for a call.
pub fn corridor_exempt(
    mandates: &MandateRegistry,
    machine: &str,
    call: &crate::writes::build::CallSpec,
    leaf: &Leaf<'_>,
) -> Result<bool> {
    let action = call_action(call);
    exempt(
        mandates,
        machine,
        crate::onboard::corridor::corridor_executes_without_mandate(
            crate::writes::build::label_for(call),
            action,
        ) && !leaf.pays_outside(action),
    )
}

/// Simulation's answer when no mandate governs: allow only under the exemption.
pub fn simulate_without_mandate(
    mandates: &MandateRegistry,
    call: &crate::writes::build::CallSpec,
    machine: String,
    leaf: &Leaf<'_>,
) -> serde_json::Value {
    match corridor_exempt(mandates, &machine, call, leaf) {
        Ok(true) => serde_json::json!({
            "verdict": "allow",
            "note": "corridor action: no mandate required (starter-kit swap / basic-ops harvest)",
            "enforced": false,
        }),
        Ok(false) => serde_json::json!({
            "error": "mandate_required",
            "explanation": Error::MandateRequired(machine).to_string(),
        }),
        Err(e) => crate::pipeline::policy_error_value(e),
    }
}

/// Execution's answer when no mandate governs: `Ok(())` runs without policy
/// only under the exemption.
pub fn execute_without_mandate(
    mandates: &MandateRegistry,
    call: &crate::writes::build::CallSpec,
    machine: String,
    leaf: &Leaf<'_>,
) -> Result<()> {
    if corridor_exempt(mandates, &machine, call, leaf)? {
        Ok(())
    } else {
        Err(Error::MandateRequired(machine))
    }
}

/// The mainnet gate's "is a mandate in place, or not needed": an active
/// mandate, or the exemption read from the built call's summary.
pub fn mainnet_mandate_ok(
    mandates: &MandateRegistry,
    machine: &str,
    mandate_active: bool,
    label: &str,
    summary_json: &str,
    leaf: &Leaf<'_>,
) -> Result<bool> {
    if mandate_active {
        return Ok(true);
    }
    let action = crate::onboard::corridor::action_from_summary(summary_json);
    exempt(
        mandates,
        machine,
        crate::onboard::corridor::corridor_executes_without_mandate_from_summary(
            label,
            summary_json,
        ) && !leaf.pays_outside(action.as_deref()),
    )
}
