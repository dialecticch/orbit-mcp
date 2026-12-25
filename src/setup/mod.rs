//! On-chain readiness verification (`verify_setup`): turns cryptic
//! execute-time reverts (RouteNotRegistered, NotOperator,
//! PriceFeedRouteNotRegistered) into proactive, attributed setup guidance.
//!
//! Strictly read-only. Three layers:
//!  - requirements: PURE derivation from rootfile + config (+ mandate),
//!  - probe:        chain reads mapping each requirement to ok|missing|unverified,
//!  - this module:  report assembly + human instruction rendering.
//!
//! Reliability invariant (never cry wolf): a failed READ is `unverified`,
//! never `missing` — an RPC flake must not report "not configured".

mod absent_module;
pub mod cache;
pub mod conformance;
// Reads the signed mandate (write build only, like `policy`).
#[cfg(feature = "write")]
pub mod containment;
pub mod cooldowns;
/// Re-exported from `makinax::ext::dyn_call`.
pub use makinax::ext::dyn_call;
#[cfg(test)]
mod guardian_reserve_tests;
#[cfg(test)]
mod operator_reserve_tests;
#[cfg(feature = "write")]
pub mod preflight;
pub mod probe;
pub mod requirements;
pub mod verdict_store;

use serde::Serialize;

/// Who fixes a gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fixer {
    SafeOwner,
    HostAgent,
    Makina,
    Curator,
    Provider,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Ok,
    Missing,
    Unverified,
}

/// The exact remediation for a missing requirement.
#[derive(Debug, Clone, Serialize)]
pub struct Fix {
    pub owner: Fixer,
    /// Exact action with params, e.g. "addRecipient(1, 0xe599…8E44)".
    pub action: String,
    /// Machine-readable params (addresses, ids, calldata when computable).
    pub params: serde_json::Value,
    /// Where to do it: "Makina Safe app" | "config.toml" | "owner page" | …
    #[serde(rename = "where")]
    pub where_: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub requirement: String,
    pub status: CheckStatus,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<Fix>,
    /// Set when this requirement is deliberately not this Safe's to satisfy,
    /// carrying why. Such a check is still reported but does not count against
    /// `ready` and contributes no instruction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_of_scope: Option<String>,
}

/// `Fix.params` key carrying the vault-share suspicion: the declared
/// `setFeedRoute` target is an instruction-valued share, so registering the
/// route risks double-counting. Written by `probe::declared_check`, read by
/// the execute-time gate (`preflight::gate`), which must never HARD-refuse on
/// a requirement the same check tells the owner not to satisfy. Shared so the
/// producer and the consumer cannot drift apart silently.
pub const SUSPECT_ROUTE_KEY: &str = "suspect_route";

/// Is this check the suspect-vault-share case? See `SUSPECT_ROUTE_KEY`.
pub fn is_suspect_vault_share_route(c: &Check) -> bool {
    c.fix
        .as_ref()
        .is_some_and(|f| f.params.get(SUSPECT_ROUTE_KEY).is_some())
}

/// `Fix.params` key marking a feed route that is REGISTERED but whose
/// aggregator has fallen behind the staleness threshold the module declares
/// for it. Written by `probe`, read by `preflight::gate`.
pub const STALE_ROUTE_KEY: &str = "stale_route";

/// Is this check the stale-route case? See `STALE_ROUTE_KEY`.
pub fn is_stale_route(c: &Check) -> bool {
    c.fix
        .as_ref()
        .is_some_and(|f| f.params.get(STALE_ROUTE_KEY).is_some())
}

/// Is this fixer someone outside this Safe and Orbit?
///
/// `SafeOwner` and `HostAgent` are local actors; the others are third parties
/// who must be asked rather than instructed.
pub fn is_third_party(f: Fixer) -> bool {
    match f {
        Fixer::SafeOwner | Fixer::HostAgent => false,
        Fixer::Makina | Fixer::Curator | Fixer::Provider => true,
    }
}

/// How to reach an actor. Plain language: this repo has no support endpoint
/// for any of them.
fn contact_for(f: Fixer) -> Option<String> {
    match f {
        Fixer::SafeOwner | Fixer::HostAgent => None,
        Fixer::Makina => Some(
            "ask Makina governance — this is a protocol-level decision, not a Safe setting"
                .to_string(),
        ),
        Fixer::Curator => Some(
            "ask the curator who publishes this package — their manifest or their feed is the \
             thing that must change"
                .to_string(),
        ),
        Fixer::Provider => Some("ask the provider that operates this venue or bridge".to_string()),
    }
}

/// Which onboarding stage a requirement's failure belongs to.
///
/// Deliberately partial: `None` means "not attributable", never "unblocked".
/// `StageFacts::third_party_blockers` attaches a blocker to a stage by matching
/// the stage's label inside the blocker text, so a blocker naming no stage has
/// nowhere to land. Requirements with no stage (a Makina-owned bridge encoder,
/// a suspended provider) produce no blocker.
fn stage_label_for(requirement: &str) -> Option<&'static str> {
    match requirement {
        "module_exists" => Some("identity_ok"),
        _ => None,
    }
}

/// The third-party blockers a report actually contains.
///
/// A blocker is emitted for a check that is `Missing` with an external fixer.
/// `Unverified` is excluded: a requirement nobody could check is not blocked on
/// a third party. `SafeOwner` is excluded because those render as
/// instructions.
pub fn third_party_blockers(checks: &[Check]) -> Vec<(String, String, Option<String>)> {
    checks
        .iter()
        .filter(|c| c.status == CheckStatus::Missing && c.out_of_scope.is_none())
        .filter_map(|c| {
            let fix = c.fix.as_ref()?;
            if !is_third_party(fix.owner) {
                return None;
            }
            let stage = stage_label_for(&c.requirement)?;
            let who = format!("{:?}", fix.owner).to_lowercase();
            Some((
                format!("{stage}: {} — {}", c.requirement, c.detail),
                who,
                contact_for(fix.owner),
            ))
        })
        .collect()
}

/// Checks that `verify_setup` reports as `missing`, so they count against
/// `ready`, but that must never hard-refuse execution.
///
/// * The suspect vault-share route: refusing would demand the route the same
///   check says not to sign.
/// * The stale route: blocking on it would block exits, since the execute-time
///   gate keys on `feed_route` for any token-touching action and has no notion
///   of direction (see [`crate::truth`]).
///
/// Loud, not blocking; the on-chain revert stays the backstop. `ready` is a
/// claim about the machine; the gate is an action on funds. Claims fail closed;
/// exits fail open.
pub fn is_loud_but_not_blocking(c: &Check) -> bool {
    is_suspect_vault_share_route(c) || is_stale_route(c)
}

#[derive(Debug, Clone, Serialize)]
pub struct SetupReport {
    pub machine: String,
    pub chain: String,
    pub ready: bool,
    pub checks: Vec<Check>,
    /// Ordered, human-executable steps — missing checks only. A waiting
    /// `finalize_root_update` comes first; the rest are grouped by fixer:
    /// safe_owner, then makina, then curator, then provider.
    pub instructions: Vec<String>,
    /// Present when any check could not be verified (RPC failures): ready is
    /// false but that is "could not verify", NOT "misconfigured".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Package-quality findings: requirements the rootfile clearly needs that no
    /// installed package declared. The inference-based safety net still checks
    /// them; this tells the curator what their manifest missed.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub package_warnings: Vec<String>,
    /// Whether the on-chain root still corresponds to the installed packages.
    /// `provenance_unknown` means Orbit cannot verify it, not that it is fine.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub root_provenance: Option<serde_json::Value>,
    /// This safe booted with no instruction whitelist. Carries the real reason
    /// (not configured vs. the actual load error) and the fact that execution is
    /// unavailable.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub unrooted: Option<serde_json::Value>,
    /// Probes performed, waves, and wall-clock, plus the reminder that
    /// `execute_action` self-gates, so an agent must not run this before every
    /// action.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub verification_cost: Option<serde_json::Value>,
    /// The package steps this Safe's live root carries and where each stands
    /// (`activation::status_rows`). Absent when none is declared.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub activation_steps: Option<serde_json::Value>,
    /// What limits total loss if the agent key leaks: the watchdog's total-loss
    /// limit (from the signed mandate, or plainly not set). The module waits are
    /// the `module_cooldown:*` checks.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub containment: Option<serde_json::Value>,
}

/// The report for a safe that has no instruction root.
///
/// A newly provisioned Safe always starts here (a rootfile is per-Safe and
/// per-composition, produced by `compose_root`), so this reads as a normal
/// starting state with a path out.
pub fn unrooted_report(machine: &str, chain: &str, reason: &str) -> SetupReport {
    SetupReport {
        machine: machine.to_string(),
        chain: chain.to_string(),
        ready: false,
        checks: Vec::new(),
        instructions: vec![
            "Choose a curated package: list_packages, then audit_package to see what it claims"
                .into(),
            "install_package — records it for this safe (nothing on-chain yet)".into(),
            "compose_root — builds the whitelist locally and returns setAllowedInstrRoot as \
             Tx-Builder JSON"
                .into(),
            "The Safe OWNER signs setAllowedInstrRoot. No tool can do this for you — that is the \
             security boundary, not an omission."
                .into(),
            "Point [safes.<name>].rootfile at the composed rootfile, then run refresh_state".into(),
            "verify_setup again — it should go green (root_matches)".into(),
        ],
        // No raw OS error in the human sentence: the error is already in
        // `unrooted.reason`; the sentence says there is no root yet and stops.
        note: Some(
            "this safe has no instruction root yet, so there is nothing it can execute. That is \
             the expected state of a newly provisioned Safe."
                .to_string(),
        ),
        package_warnings: Vec::new(),
        root_provenance: None,
        verification_cost: None,
        activation_steps: None,
        containment: None,
        unrooted: Some(serde_json::json!({
            "reason": reason,
            "execution_available": false,
            "disposition": "notify",
        })),
    }
}

/// First sitting is not done: corridor packages are not installed.
/// Do not treat `verify_setup` succeeding as the rail being green.
pub fn unrooted_first_sitting_incomplete_report(
    machine: &str,
    chain: &str,
    reason: &str,
) -> SetupReport {
    SetupReport {
        machine: machine.to_string(),
        chain: chain.to_string(),
        ready: false,
        checks: Vec::new(),
        instructions: vec![
            format!("`{machine}` setup is incomplete. Check get_onboarding_status for the confirmed package selection and any missing or unsupported packages on `{chain}`."),
            "Install the missing selected packages using this Safe's credential and actual entitlement, then compose_root the complete selection and generate one owner batch.".into(),
        ],
        note: Some("Setup is incomplete; package readiness and the initial root still need verification.".into()),
        package_warnings: Vec::new(),
        root_provenance: None,
        verification_cost: None,
        activation_steps: None,
        containment: None,
        unrooted: Some(serde_json::json!({
            "reason": reason,
            "execution_available": false,
            "disposition": "notify",
            "working_kit": false,
            "first_sitting_incomplete": true,
        })),
    }
}

/// No Safe exists yet, or the first setup approval is already prepared: either way nothing is
/// installed, composed or generated from here.
pub fn unrooted_setup_under_way_report(
    machine: &str,
    chain: &str,
    reason: &str,
    approval_prepared: bool,
) -> SetupReport {
    let step = if approval_prepared {
        SETUP_APPROVAL_PREPARED
    } else {
        SETUP_NOT_FINISHED
    };
    SetupReport {
        machine: machine.to_string(),
        chain: chain.to_string(),
        ready: false,
        checks: Vec::new(),
        instructions: vec![step.into()],
        note: Some(step.into()),
        package_warnings: Vec::new(),
        root_provenance: None,
        verification_cost: None,
        activation_steps: None,
        containment: None,
        unrooted: Some(serde_json::json!({
            "reason": reason,
            "execution_available": false,
            "disposition": "notify",
            "setup_approval_prepared": approval_prepared,
        })),
    }
}

pub const SETUP_APPROVAL_PREPARED: &str = "A setup approval is already prepared for this Safe. Do not prepare another. Read get_reviewed_batch_status: if it ran, failed or was rejected, follow its next. If the owner hasn't approved it, follow get_onboarding_status.next: it says whether to send it or wait.";
/// The module isn't there yet because the owner's setup approval creates it.
pub const MODULE_CREATED_BY_APPROVAL: &str = "The owner's setup approval creates this Safe's module, so it isn't there yet. That is expected, and there is nothing to ask Makina. Setup isn't finished: follow get_onboarding_status.next.";
pub const SETUP_NOT_FINISHED: &str = "Setup isn't finished. Follow get_onboarding_status.next.";

/// While the owner's setup approval still has to create the module, that approval is the one next
/// step: every other gap is something the same approval sets, or can't be read before it. The
/// checks stay in the report.
pub fn name_the_approval_first(report: &mut SetupReport) {
    let waits = report.checks.iter().any(|c| {
        c.fix
            .as_ref()
            .is_some_and(|f| f.action == MODULE_CREATED_BY_APPROVAL)
    });
    if waits {
        report.instructions = vec![MODULE_CREATED_BY_APPROVAL.into()];
        report.note = Some(MODULE_CREATED_BY_APPROVAL.into());
    }
}

/// Corridor packages are installed but the root is not composed yet.
/// First sitting still owes `compose_root` (no mandate).
pub fn unrooted_working_kit_report(machine: &str, chain: &str, reason: &str) -> SetupReport {
    SetupReport {
        machine: machine.to_string(),
        chain: chain.to_string(),
        ready: false,
        checks: Vec::new(),
        instructions: vec![
            format!(
                "`{machine}` has corridor packages but no instruction root — compose_root \
                 starter-kit + basic-ops now (no mandate)"
            ),
            "Then generate_onboarding_batch so setAllowedInstrRoot rides the one owner batch"
                .into(),
            "Deposit the Safe, then get_swap_quote — the quote sets executable:false when a \
             pair has no on-module feed route (do not assume WETH/USDC is registered)"
                .into(),
            format!(
                "verify_setup({machine}) stays unrooted until that corridor root is signed; \
                 ready:false here means compose, not a paid leftover"
            ),
        ],
        note: Some(
            "this safe has corridor packages but no instruction root yet — compose_root \
             (no mandate), then the owner batch with setAllowedInstrRoot."
                .to_string(),
        ),
        package_warnings: Vec::new(),
        root_provenance: None,
        verification_cost: None,
        activation_steps: None,
        containment: None,
        unrooted: Some(serde_json::json!({
            "reason": reason,
            "execution_available": false,
            "disposition": "notify",
            "working_kit": true,
        })),
    }
}

#[cfg(test)]
mod unrooted_working_kit {
    use super::*;

    #[test]
    fn first_sitting_without_packages_is_not_green() {
        let r =
            unrooted_first_sitting_incomplete_report("base-safe", "base", "no rootfile configured");
        assert!(!r.ready);
        assert_eq!(
            r.unrooted.as_ref().unwrap()["first_sitting_incomplete"],
            true
        );
        let blob = format!("{} {:?}", r.note.as_deref().unwrap_or(""), r.instructions);
        assert!(blob.contains("confirmed package selection"), "{blob}");
        assert!(!blob.contains("basic-ops"), "{blob}");
        assert!(
            blob.contains("NOT done") || blob.contains("incomplete"),
            "{blob}"
        );
        assert!(!blob.contains("compose_root — builds"), "{blob}");
    }

    #[test]
    fn corridor_installed_but_unrooted_prescribes_compose() {
        let r = unrooted_working_kit_report("base-safe", "base", "no rootfile configured");
        assert!(!r.ready);
        assert_eq!(r.unrooted.as_ref().unwrap()["working_kit"], true);
        let blob = format!("{} {:?}", r.note.as_deref().unwrap_or(""), r.instructions);
        assert!(blob.contains("get_swap_quote"), "{blob}");
        assert!(
            !blob.contains("compose_root — builds"),
            "the paid way-out must not be the corridor leftover: {blob}"
        );
        assert!(
            r.instructions
                .iter()
                .any(|i| i.contains("compose_root") && i.contains("no mandate")),
            "{:?}",
            r.instructions
        );
        assert!(
            !r.instructions
                .iter()
                .any(|i| i.contains("Do not compose_root")),
            "{:?}",
            r.instructions
        );
    }

    #[test]
    fn paid_unrooted_still_names_compose() {
        let r = unrooted_report("base-safe", "base", "no rootfile configured");
        assert!(
            r.instructions
                .iter()
                .any(|i| i.contains("compose_root — builds")),
            "{:?}",
            r.instructions
        );
    }
}

/// Is this safe actually being served market data?
///
/// A check rather than a flag, so it participates in `ready` through the same
/// `.all()` as every other check, appears in `checks[]` and carries an
/// instruction. It degrades the verdict and adds no gate: a feed outage must
/// never block an install or an exit.
///
/// `None` when the safe has no feed-bearing package: there is no market data to
/// require.
/// Is the emergency stop actually live?
///
/// `ready` means the pause path is installed and its watchdog is alive, not that
/// the pause has ever been exercised: a heartbeat is evidence a process is
/// running, not that the stop works. The gap is stated in `detail`.
///
/// `None` when no guardian is resolvable: there is no pause path to be live
/// (reported by `GuardianAuthorized`).
pub fn watchdog_liveness_check(
    guardian_resolvable: bool,
    heartbeat_age_s: Option<i64>,
    stale_after_s: i64,
    scoped_out: Option<String>,
) -> Option<Check> {
    if !guardian_resolvable {
        return None;
    }
    let requirement = "watchdog_live".to_string();
    let (status, detail) = match heartbeat_age_s {
        // Never beaten is neither a config gap (`missing`) nor `ok`.
        None => (
            CheckStatus::Missing,
            "the watchdog has NEVER run on this install (no heartbeat was ever written), so the \
             guardian pause path — the only thing that can pause this module — is not live. The \
             module is configured for an emergency stop that cannot fire"
                .to_string(),
        ),
        Some(age) if age > stale_after_s => (
            CheckStatus::Missing,
            format!(
                "the watchdog last beat {age}s ago (stale after {stale_after_s}s), so it has run \
                 but is not running NOW. The pause path is unattended: whatever stopped it stopped \
                 the emergency stop"
            ),
        ),
        Some(age) => (
            CheckStatus::Ok,
            format!(
                "watchdog beat {age}s ago. NOTE: this proves the watchdog PROCESS is alive, not \
                 that a pause would succeed — no pause has been executed against this module"
            ),
        ),
    };
    Some(Check {
        requirement,
        status,
        detail,
        fix: matches!(status, CheckStatus::Missing).then(|| Fix {
            owner: Fixer::HostAgent,
            action: "After guardian native funding is verified, call prepare_watchdog for this Safe \
                     to configure/start the watchdog and verify a recent healthy cycle. Inspect any \
                     existing unverified process; do not start a duplicate. Report an unsupported \
                     host or startup blocker."
                .to_string(),
            params: serde_json::json!({ "service": "watchdog" }),
            where_: "host agent".into(),
        }),
        out_of_scope: scoped_out,
    })
}

/// Only a fresh, healthy cycle from a verified live process for this exact
/// chain/Safe/module/guardian can establish readiness. A legacy heartbeat cannot.
///
/// When it is not ready, the check says why, from the watchdog's own per-Safe
/// result, and each reason gets its own fix: a stopped process is started again
/// (`prepare_watchdog`), a guardian that can't pay for a pause gets gas, a
/// connection problem is a connection problem.
pub fn scoped_watchdog_check(
    guardian_resolvable: bool,
    scope: Option<&crate::watchdog_runtime::Scope>,
    cycle: Option<&crate::watchdog_runtime::Cycle>,
    machine: &str,
    now: i64,
) -> Option<Check> {
    let matched = scope
        .zip(cycle)
        .filter(|(scope, cycle)| cycle.matches(scope, now));
    let age = matched.map(|(_, cycle)| now - cycle.observed_unix);
    let mut check = watchdog_liveness_check(guardian_resolvable, age, 60, None)?;
    let status = scope.zip(cycle).and_then(|(s, c)| c.status_for(s));
    match age {
        Some(age) => {
            check.detail = format!(
                "A healthy watchdog cycle for this chain, Safe, module and guardian was observed {age}s ago from a verified live process. This does not prove that a pause would succeed; no pause has been executed against this module."
            );
            // A stretch it carried on past is said plainly, always.
            if let Some(gap) = status.and_then(|s| s.skipped.as_ref()) {
                check.detail.push_str(&format!(
                    " Earlier, the watchdog could not read {} on this network (no connection kept logs that far back), so any loss in that stretch was not counted.",
                    gap.words()
                ));
            }
            // And the stretches skipped before it that the loss window still reaches.
            for gap in status.map_or(&[][..], |s| &s.earlier_skipped[..]) {
                check.detail.push_str(&format!(
                    " Before that, it also could not read {}.",
                    gap.words()
                ));
            }
        }
        None => {
            let (detail, fix) = watchdog_not_ready(scope, cycle, status, machine, now);
            check.detail = detail;
            check.fix = Some(fix);
        }
    }
    Some(check)
}

/// Why this Safe's watchdog is not ready, in plain words, and the one fix that
/// matches that reason.
fn watchdog_not_ready(
    scope: Option<&crate::watchdog_runtime::Scope>,
    cycle: Option<&crate::watchdog_runtime::Cycle>,
    status: Option<&crate::watchdog_runtime::ScopeStatus>,
    machine: &str,
    now: i64,
) -> (String, Fix) {
    use crate::watchdog_runtime::ProblemKind as K;
    let host = |action: String, params: serde_json::Value| Fix {
        owner: Fixer::HostAgent,
        action,
        params,
        where_: "host agent".into(),
    };
    let prepare = || {
        host(
            "After guardian native funding is verified, call prepare_watchdog for this Safe \
             to configure/start the watchdog and verify a recent healthy cycle. Inspect any \
             existing unverified process; do not start a duplicate. Report an unsupported \
             host or startup blocker."
                .into(),
            serde_json::json!({"service":"watchdog", "tool":"prepare_watchdog", "arguments":{"safe":machine}}),
        )
    };
    let when = |t: i64| {
        chrono::DateTime::from_timestamp(t, 0)
            .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
            .unwrap_or_else(|| "an unknown time".into())
    };
    let Some(scope) = scope else {
        return (
            "Orbit could not tell which guardian and network this Safe's watchdog uses, so its protection can't be checked.".into(),
            prepare(),
        );
    };
    let Some(cycle) = cycle else {
        return (
            "The watchdog has not run on this computer yet, so nothing can pause this Safe in an emergency.".into(),
            prepare(),
        );
    };
    if !cycle.live() {
        return (
            format!(
                "The watchdog isn't running: its last check was at {}. Nothing can pause this Safe in an emergency until it runs again.",
                when(cycle.observed_unix)
            ),
            prepare(),
        );
    }
    if !cycle.scopes.contains(scope) {
        return (
            "The watchdog is running, but it isn't watching this Safe with this module and guardian yet.".into(),
            prepare(),
        );
    }
    let age = now - cycle.observed_unix;
    if !(0..=60).contains(&age) {
        return (
            format!(
                "The watchdog is running, but its last finished check was {age}s ago; it checks at least every minute when it works."
            ),
            prepare(),
        );
    }
    let Some(status) = status.filter(|s| !s.ok) else {
        // An older watchdog without per-Safe results: its own last words.
        let said = cycle
            .error
            .as_deref()
            .map(|e| format!(" It reported: {}", crate::redact::no_urls(e)))
            .unwrap_or_default();
        return (
            format!(
                "The watchdog is running and checked {age}s ago, but did not confirm this Safe.{said}"
            ),
            prepare(),
        );
    };
    let reason = status
        .reason
        .as_deref()
        .map(crate::redact::no_urls)
        .unwrap_or_else(|| "it gave no reason".into());
    let lead = format!("The watchdog is running and checked this Safe {age}s ago, but");
    let guardian = scope.guardian.to_checksum(None);
    let gas_fix = || Fix {
        owner: Fixer::SafeOwner,
        action: format!(
            "send native gas to the guardian {guardian} so it can pay for a pause. From chat, \
             get_protection_plan shows how much and enable_guardian_protection sends it after \
             the owner approves."
        ),
        params: serde_json::json!({"role":"guardian","address":guardian,"tool":"get_protection_plan","arguments":{"safe":machine}}),
        where_: "any wallet, or from chat".into(),
    };
    let wait = |action: &str| host(action.into(), serde_json::json!({"wait": true}));
    match status.kind {
        K::GuardianGas => (
            format!("{lead} the guardian can't pay for one pause at the current gas price. {reason}"),
            gas_fix(),
        ),
        K::TripWaiting => (
            format!("{lead} a loss trip is waiting to pause this Safe and the guardian needs gas to send it. {reason}"),
            gas_fix(),
        ),
        K::GuardianGasUnchecked | K::NodeLag | K::RateLimited => (
            format!("{lead} it could not read this network well enough to confirm protection. {reason}"),
            host(
                "Nothing to restart: the watchdog tries again on every check. If this stays, \
                 check this network's connection (get_watchdog_settings shows it)."
                    .into(),
                serde_json::json!({"tool":"get_watchdog_settings","arguments":{"safe":machine}}),
            ),
        ),
        K::LogsNotKept => (
            format!("{lead} {}", lower_first(&reason)),
            host(
                "Either add a network connection that keeps older logs for this network \
                 (record_rpc_profile), or wait: the watchdog carries on by itself and reports \
                 the blocks it could not read."
                    .into(),
                serde_json::json!({"tool":"record_rpc_profile","wait": true}),
            ),
        ),
        K::SkipBlocked => (
            format!("{lead} {}", lower_first(&reason)),
            host(
                "Correct the network connection named above with record_rpc_profile, or remove \
                 it if it isn't needed (connections are counted in the order they were added). \
                 Nothing is skipped until then."
                    .into(),
                serde_json::json!({"tool":"record_rpc_profile"}),
            ),
        ),
        K::SkippedInWindow => (
            format!("{lead} {}", lower_first(&reason)),
            host(
                format!(
                    "Nothing to do: protection is confirmed again by itself at {}. Check again then.",
                    status.confirmed_again_unix.map_or_else(|| "a later check".into(), when)
                ),
                serde_json::json!({"wait": true, "confirmed_again_unix": status.confirmed_again_unix}),
            ),
        ),
        K::CatchingUp => (
            format!("{lead} it is still reading this Safe's recent activity. {reason}"),
            wait("Wait a minute and check again; the watchdog continues by itself."),
        ),
        K::Unmeasured => (
            format!("{lead} a deposit or withdrawal is still waiting to be checked for loss. {reason}"),
            wait("Wait and check again; health_check's loss_check shows what is waiting."),
        ),
        K::Pausing => (
            format!("{lead} a pause of this Safe is under way or needs checking. {reason}"),
            wait("Do not start anything new on this Safe; check its paused state and report this reason to the owner."),
        ),
        K::Setup => (
            format!("{lead} its setup on chain doesn't match. {reason}"),
            host(
                "Run verify_setup's other checks for this Safe: they name the setup step that is missing.".into(),
                serde_json::json!({"tool":"verify_setup","arguments":{"safe":machine}}),
            ),
        ),
        K::None | K::Other => (
            format!("{lead} could not confirm it. {reason}"),
            wait("The watchdog tries again on every check; if this reason stays, report it."),
        ),
    }
}

/// A sentence continued mid-line: its first letter in lower case.
fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Whose funding is in question: the axis the floor is parameterised by. The
/// guardian's balance is spent by a single event that must not fail; the
/// operator's by ordinary work, continuously. One parameterised function keeps
/// a single definition of "enough".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GasRole {
    /// Submits `pause()` when the watchdog fires. Occasional, and urgent.
    Guardian,
    /// Broadcasts every execution and pays the gas for all of them.
    Operator,
}

impl GasRole {
    /// `(gas units per action, how many actions the floor must cover)`.
    /// The ONE place the two roles' arithmetic differs.
    fn units_and_reserve(self) -> (u128, u128) {
        match self {
            Self::Guardian => (PAUSE_GAS_UNITS, PAUSE_RESERVE_MULTIPLE),
            Self::Operator => (ACTION_GAS_UNITS, OPERATOR_ACTION_RESERVE),
        }
    }

    /// What ONE unit of this role's job costs at this price: one pause for
    /// the guardian, one measured action for the operator. The alert line of
    /// [`gas_reserve`]: under it, the key's next transaction cannot be paid.
    pub fn one_unit_wei(self, gas_price_wei: u128) -> alloy::primitives::U256 {
        let (units, _) = self.units_and_reserve();
        alloy::primitives::U256::from(units) * alloy::primitives::U256::from(gas_price_wei)
    }

    /// The owner sentence for a key that can still do its job but is under
    /// its reserve ([`GasReserve::BelowReserve`]).
    pub fn top_up_advisory(self) -> &'static str {
        match self {
            Self::Guardian => GUARDIAN_TOP_UP_ADVISORY,
            Self::Operator => OPERATOR_TOP_UP_ADVISORY,
        }
    }

    /// One unit of the job, singular, for the printed arithmetic.
    fn unit_noun(self) -> &'static str {
        match self {
            Self::Guardian => "pause",
            Self::Operator => "action",
        }
    }

    /// What the key cannot do now when it is under one unit.
    fn cannot_now(self) -> &'static str {
        match self {
            Self::Guardian => "submit pause() now",
            Self::Operator => "broadcast an action now",
        }
    }

    /// The check's requirement label.
    pub fn requirement(self) -> &'static str {
        match self {
            Self::Guardian => "guardian_funded",
            Self::Operator => "operator_funded",
        }
    }

    pub fn noun(self) -> &'static str {
        match self {
            Self::Guardian => "guardian",
            Self::Operator => "operator",
        }
    }

    /// What the reserve is counted in, so the printed arithmetic reads as the
    /// thing it is actually about.
    fn reserve_noun(self) -> &'static str {
        match self {
            Self::Guardian => "pauses",
            Self::Operator => "actions",
        }
    }

    /// Why this key needs gas — the sentence that tells a reader what breaks.
    fn purpose(self) -> &'static str {
        match self {
            Self::Guardian => {
                "it holds no positions and needs only enough to submit pause() when the watchdog \
                 fires"
            }
            Self::Operator => {
                "it broadcasts every execution and pays the gas for all of them — an unfunded \
                 operator fails at BROADCAST, after the action has already been approved and \
                 simulated"
            }
        }
    }

    /// The limit of what an `Ok` proves. Paying for a transaction is not the
    /// transaction working, and the disclosure has to name the ROLE's own
    /// action or it sends the reader to the wrong key.
    fn ok_proves_nothing_about(self) -> &'static str {
        match self {
            Self::Guardian => {
                "not that a pause would succeed — no pause has been executed against this module"
            }
            Self::Operator => {
                "not that any action would succeed — no action has been broadcast from this key"
            }
        }
    }

    /// What a zero balance means for this role, concretely.
    fn cannot_act_at_all(self) -> &'static str {
        match self {
            Self::Guardian => {
                "so it cannot submit pause() at any gas price. The emergency stop is authorized \
                 and watched, and it would fail on broadcast"
            }
            Self::Operator => {
                "so it cannot broadcast anything at any gas price. Every action will be approved, \
                 simulated, and then fail at the last step"
            }
        }
    }
}

/// Gas units a `pause()` costs. Deliberately generous — a pause is a small
/// state write, and a floor derived from an under-estimate is worse than no
/// floor because it reports green.
pub const PAUSE_GAS_UNITS: u128 = 150_000;

/// Gas units ONE operator action costs, measured: the largest measured action
/// (a live Base swap mined with limit 1,139,794) rounded up, as for
/// [`PAUSE_GAS_UNITS`]. See the differential table in [`crate::writes::gas`].
///
/// Eight times a pause: the guardian's entire reserve of five pauses does not
/// pay for one execution, so the operator cannot inherit the guardian's floor.
pub const ACTION_GAS_UNITS: u128 = 1_200_000;

/// How many pauses the guardian's reserve covers at the current gas price: the
/// level it is funded to, and the line under which a top-up is advised.
///
/// Not one, because the guardian pauses when gas spikes and may have to retry.
/// It is not the alarm line: a guardian that can still pay for one pause is
/// protected. See [`guardian_reserve`].
pub const PAUSE_RESERVE_MULTIPLE: u128 = 5;

/// How many pauses the guardian must be able to pay for, at the current gas price, before
/// protection starts without a top-up.
///
/// More than one, because a pause signs with a fee limit of about twice the current price. Fewer
/// than [`PAUSE_RESERVE_MULTIPLE`], because a guardian a little under its full reserve is safer
/// with protection on than off. It decides only that start: the level a top-up fills to and the
/// alert line are unchanged.
pub const PROTECTION_START_PAUSES: u128 = 3;

/// How many actions the operator's reserve covers at the current gas price: the
/// level it is funded to, and the line under which a top-up is advised.
///
/// Not the alarm line: the alert is one measured action ([`one_action_wei`]);
/// under the reserve the check is `ok` with [`OPERATOR_TOP_UP_ADVISORY`]. See
/// [`gas_reserve`]. Funding targets still fund to this reserve. Three is an
/// action, a retry, and the next action: a reserve, not a budget.
pub const OPERATOR_ACTION_RESERVE: u128 = 3;

/// The single producer of "how much native gas is enough".
///
/// Every surface that judges a key's funding calls this: `verify_setup`'s
/// [`key_gas_check`] and `get_onboarding_status`'s executability facts, for both
/// roles. Taking the role as an argument keeps one place where "enough" is
/// decided; a third role is a compiler error at [`GasRole::units_and_reserve`].
pub fn gas_floor_wei(role: GasRole, gas_price_wei: u128) -> alloy::primitives::U256 {
    let (units, reserve) = role.units_and_reserve();
    // In U256, saturating: a gas price read from an RPC is not bounded and a u128
    // product can overflow.
    use alloy::primitives::U256;
    U256::from(units)
        .saturating_mul(U256::from(gas_price_wei))
        .saturating_mul(U256::from(reserve))
}

/// Sufficiency is judged at the fee the send signs with.
#[cfg(test)]
mod send_fee_tests {
    use alloy::providers::{ProviderBuilder, mock::Asserter};

    #[tokio::test]
    async fn the_fee_cap_wins_over_the_going_price() {
        let a = Asserter::new();
        // eth_gasPrice: 0.1 gwei.
        a.push_success(&alloy::primitives::U256::from(100_000_000u64));
        // eth_feeHistory: base fee 0.1 gwei, no tip.
        a.push_success(&serde_json::json!({
            "oldestBlock": "0x1",
            "baseFeePerGas": ["0x5f5e100", "0x5f5e100"],
            "gasUsedRatio": [0.5],
            "reward": [["0x0"]]
        }));
        let p = ProviderBuilder::new().connect_mocked_client(a);
        let fee = super::send_fee_per_gas(&p).await.unwrap();
        assert!(fee > 100_000_000, "{fee}");
        // One action at the going price looks affordable; at the fee the send signs
        // with it is not.
        let balance = alloy::primitives::U256::from(158_534_740_396_757u64);
        assert!(super::gas_reserve(super::GasRole::Operator, balance, 100_000_000).can_act());
        assert!(!super::gas_reserve(super::GasRole::Operator, balance, fee).can_act());
    }

    fn answers(price: u64, base: u64, tips: &[u64]) -> Asserter {
        let a = Asserter::new();
        a.push_success(&alloy::primitives::U256::from(price));
        let hex = |v: &u64| format!("{v:#x}");
        a.push_success(&serde_json::json!({
            "oldestBlock": "0x1",
            "baseFeePerGas": vec![hex(&base); tips.len() + 1],
            "gasUsedRatio": vec![0.5; tips.len()],
            "reward": tips.iter().map(|t| vec![hex(t)]).collect::<Vec<_>>(),
        }));
        a
    }

    async fn going(a: Asserter) -> u128 {
        let p = ProviderBuilder::new().connect_mocked_client(a);
        super::going_fee_per_gas(&p).await.unwrap()
    }

    /// The tip is counted where `eth_gasPrice` leaves it out, once, on one base fee.
    #[tokio::test]
    async fn the_going_fee_is_base_fee_and_tip() {
        let base = 109_000_000;
        assert_eq!(
            going(answers(base, base, &[2_000_000_000; 3])).await,
            2_109_000_000
        );
        // Nobody pays a tip: exactly today's price.
        assert_eq!(going(answers(base, base, &[0; 3])).await, 109_000_000);
        // A price that already counts more is never lowered.
        assert_eq!(going(answers(300, 100, &[50; 3])).await, 300);
        // A tip above the one in the price raises it by exactly the difference.
        assert_eq!(going(answers(130, 100, &[50; 3])).await, 150);
    }

    /// Only HyperEVM has a figure, and protection is told the amount without advice to wait.
    #[test]
    fn unusually_high_fees_are_named_only_where_measured() {
        let limit = super::HYPEREVM_UNUSUAL_FEE_PER_GAS;
        let networks: Vec<&str> = makinax::ext::chains::KNOWN.iter().map(|c| c.key).collect();
        let hyperevm = crate::kit_chain::network_by_key("hyperevm").unwrap();
        assert_eq!(hyperevm.chain_id, 999);
        let hyperevm = hyperevm.key;
        assert!(
            networks.contains(&hyperevm)
                && networks.contains(&"base")
                && networks.contains(&"mainnet")
        );
        assert!(super::fees_unusually_high(hyperevm, limit + 1));
        // Exactly the limit isn't above it.
        assert!(!super::fees_unusually_high(hyperevm, limit));
        for other in networks {
            if other != hyperevm {
                assert!(!super::fees_unusually_high(other, limit + 1), "{other}");
                assert!(!super::fees_unusually_high(other, limit * 50), "{other}");
            }
        }
        assert!(super::high_fees_protection_note(hyperevm, limit).is_none());
        let note = super::high_fees_protection_note(hyperevm, limit + 1).unwrap();
        assert!(!note.contains("recommends waiting"), "{note}");
    }

    /// The tip can't be read: `eth_gasPrice` alone is judged, like the amount.
    #[tokio::test]
    async fn without_a_tip_the_gas_price_is_judged() {
        let limit = super::HYPEREVM_UNUSUAL_FEE_PER_GAS as u64;
        for (price, high) in [(limit, false), (limit + 1, true)] {
            let a = Asserter::new();
            a.push_success(&alloy::primitives::U256::from(price));
            a.push_failure_msg("eth_feeHistory not supported");
            assert_eq!(super::fees_unusually_high("hyperevm", going(a).await), high);
        }
        // With a tip, base fee and tip are judged together.
        let price = going(answers(limit - 50, limit - 50, &[51; 3])).await;
        assert!(super::fees_unusually_high("hyperevm", price));
    }

    #[tokio::test]
    async fn without_a_fee_history_the_going_fee_is_the_gas_price() {
        let a = Asserter::new();
        a.push_success(&alloy::primitives::U256::from(7u64));
        a.push_failure_msg("eth_feeHistory not supported");
        assert_eq!(going(a).await, 7);
    }

    #[tokio::test]
    async fn no_fee_history_falls_back_to_the_going_price() {
        let a = Asserter::new();
        a.push_success(&alloy::primitives::U256::from(7u64));
        a.push_failure_msg("eth_feeHistory not supported");
        let p = ProviderBuilder::new().connect_mocked_client(a);
        assert_eq!(super::send_fee_per_gas(&p).await.unwrap(), 7);
    }
}

#[cfg(test)]
mod gas_floor_overflow_tests {
    #[test]
    fn an_extreme_gas_price_saturates_instead_of_overflowing() {
        let v = super::gas_floor_wei(super::GasRole::Guardian, u128::MAX);
        assert!(v > alloy::primitives::U256::from(u128::MAX));
        let normal = super::gas_floor_wei(super::GasRole::Operator, 1_000_000_000);
        assert!(normal > alloy::primitives::U256::ZERO);
    }
}

/// Where a key's balance stands against its role's two levels at one gas
/// price.
///
/// Each role's floor ([`gas_floor_wei`]) is a reserve, not the alarm line: the
/// guardian's is five pauses (a pause can be retried when gas spikes), the
/// operator's is three actions. The two questions are kept apart, and both come
/// only from here:
/// - **the alert**: can the key pay for ONE unit of its job
///   ([`GasRole::one_unit_wei`]: one pause, or one measured action, × the
///   current price)? If not, its next transaction fails on broadcast, and
///   that is a real finding;
/// - **the advisory**: is it under the role's reserve? Then it still works,
///   and a top-up is advised ([`GasRole::top_up_advisory`]).
///
/// The watchdog, `verify_setup`, `get_onboarding_status`, `health_check` and
/// the protection plan all read this, so the same balance at the same price
/// gets the same answer everywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GasReserve {
    /// Cannot pay for one pause / one action at this price: the real alert.
    CannotAct,
    /// Can pay for at least one, but holds less than the reserve: working,
    /// with a top-up advised.
    BelowReserve,
    /// At or above the full reserve.
    Funded,
}

impl GasReserve {
    /// Can the key pay for its next pause / action right now? The health line.
    pub fn can_act(self) -> bool {
        !matches!(self, Self::CannotAct)
    }

    /// Would a top-up bring it back to its full reserve?
    pub fn top_up_advised(self) -> bool {
        !matches!(self, Self::Funded)
    }
}

/// What one `pause()` costs at this price. The guardian's alert line.
pub fn one_pause_wei(gas_price_wei: u128) -> alloy::primitives::U256 {
    GasRole::Guardian.one_unit_wei(gas_price_wei)
}

/// What one operator action costs at this price ([`ACTION_GAS_UNITS`], the
/// measured figure). The operator's alert line.
pub fn one_action_wei(gas_price_wei: u128) -> alloy::primitives::U256 {
    GasRole::Operator.one_unit_wei(gas_price_wei)
}

/// **The single producer of both roles' two levels** — see [`GasReserve`].
/// A price of zero is not a price; it reads as [`GasReserve::CannotAct`]
/// rather than as funded.
pub fn gas_reserve(
    role: GasRole,
    balance_wei: alloy::primitives::U256,
    gas_price_wei: u128,
) -> GasReserve {
    if gas_price_wei == 0 || balance_wei < role.one_unit_wei(gas_price_wei) {
        GasReserve::CannotAct
    } else if balance_wei < gas_floor_wei(role, gas_price_wei) {
        GasReserve::BelowReserve
    } else {
        GasReserve::Funded
    }
}

/// The fee per gas a send from Orbit's own wallets signs with: the EIP-1559
/// fee cap alloy's filler computes (`estimate_eip1559_fees`), or the network's
/// gas price when that is higher or the fee history can't be read.
/// `eth_gasPrice` alone is the going price, not what the node checks the
/// balance against.
pub async fn send_fee_per_gas<P: alloy::providers::Provider>(
    provider: &P,
) -> std::result::Result<u128, alloy::transports::TransportError> {
    let price = provider.get_gas_price().await?;
    Ok(match provider.estimate_eip1559_fees().await {
        Ok(fees) => price.max(fees.max_fee_per_gas),
        Err(_) => price,
    })
}

/// What one unit of gas costs a send from Orbit's own wallets right now: the
/// base fee plus the tip alloy's filler adds, never below `eth_gasPrice`. Every
/// amount of gas Orbit asks for is priced at this, because on some networks
/// `eth_gasPrice` leaves the tip out. When the fee history can't be read, it is
/// `eth_gasPrice` alone.
pub async fn going_fee_per_gas<P: alloy::providers::Provider>(
    provider: &P,
) -> std::result::Result<u128, alloy::transports::TransportError> {
    Ok(gas_prices(provider).await?.1)
}

/// `eth_gasPrice` and [`going_fee_per_gas`], from one read of each. Amounts are worked out at the
/// second. Whether protection can start or still act is judged at the first, as the watchdog does:
/// a jump in tips never keeps it off.
pub async fn gas_prices<P: alloy::providers::Provider>(
    provider: &P,
) -> std::result::Result<(u128, u128), alloy::transports::TransportError> {
    let price = provider.get_gas_price().await?;
    let going = match provider.estimate_eip1559_fees_with(going_fee()).await {
        Ok(fees) => price.max(fees.max_fee_per_gas),
        Err(_) => price,
    };
    Ok((price, going))
}

/// The one network with a figure for unusually high fees: HyperEVM.
const UNUSUAL_FEE_CHAIN_ID: u64 = 999;

/// The price per gas (base fee and tip) above which Orbit calls HyperEVM's fees unusually high and
/// recommends waiting. Orbit's own figure, not a rule of Hyperliquid's: 166 samples from 16 to 23
/// December 2026 had a middle value of 0.113 gwei, and 6 of them were above 1 gwei.
pub const HYPEREVM_UNUSUAL_FEE_PER_GAS: u128 = 1_000_000_000;

/// Whether `price`, the one the amount is worked out from ([`going_fee_per_gas`]), is unusually
/// high on `chain`. The only place that decides it, and a recommendation only: it never holds back
/// a send. `false` doesn't mean that fees are normal: the tip may not have been readable, and no
/// other network has a figure.
pub fn fees_unusually_high(chain: &str, price: u128) -> bool {
    price > HYPEREVM_UNUSUAL_FEE_PER_GAS
        && crate::kit_chain::network_by_key(chain)
            .is_some_and(|c| c.chain_id == UNUSUAL_FEE_CHAIN_ID)
}

/// Said beside a protection wallet's top-up while fees are unusually high. It doesn't recommend
/// waiting: protection needs that gas whatever it costs.
pub fn high_fees_protection_note(chain: &str, price: u128) -> Option<String> {
    fees_unusually_high(chain, price).then(|| {
        format!(
            "Network fees on {} are unusually high right now, so this amount is larger than usual. Protection needs it all the same.",
            crate::kit_chain::display_name(chain)
        )
    })
}

/// alloy's own tip on one base fee, where its filler signs with two. Its floor
/// of 1 wei, used when nobody pays a tip, is not a tip.
fn going_fee() -> alloy::providers::utils::Eip1559Estimator {
    use alloy::providers::utils::{
        EIP1559_MIN_PRIORITY_FEE, Eip1559Estimation, Eip1559Estimator, eip1559_default_estimator,
    };
    Eip1559Estimator::new(|base_fee, rewards| {
        let tip = eip1559_default_estimator(base_fee, rewards).max_priority_fee_per_gas;
        let tip = if tip <= EIP1559_MIN_PRIORITY_FEE {
            0
        } else {
            tip
        };
        Eip1559Estimation {
            max_fee_per_gas: base_fee.saturating_add(tip),
            max_priority_fee_per_gas: tip,
        }
    })
}

/// The guardian's levels: [`gas_reserve`] for [`GasRole::Guardian`].
pub fn guardian_reserve(balance_wei: alloy::primitives::U256, gas_price_wei: u128) -> GasReserve {
    gas_reserve(GasRole::Guardian, balance_wei, gas_price_wei)
}

/// Whether the guardian holds enough to start protection without a top-up
/// ([`PROTECTION_START_PAUSES`]), at a price read now. A price of zero is not a price.
pub fn protection_can_start(balance_wei: alloy::primitives::U256, gas_price_wei: u128) -> bool {
    let needed = one_pause_wei(gas_price_wei)
        .saturating_mul(alloy::primitives::U256::from(PROTECTION_START_PAUSES));
    gas_price_wei != 0 && balance_wei >= needed
}

/// The price a guardian top-up is judged at: today's, or a reviewed plan's
/// own observed price when that is higher. The advice, the quote and the
/// send all judge "is a top-up due" with [`guardian_reserve`] at this price,
/// so once a plan says a top-up is due, gas easing a little before the send
/// does not turn it into "already funded"; only a higher balance does.
pub fn top_up_price(gas_price_wei: u128, reviewed_bid: Option<u128>) -> u128 {
    reviewed_bid.map_or(gas_price_wei, |bid| bid.max(gas_price_wei))
}

#[cfg(test)]
#[test]
fn a_top_up_is_judged_at_the_reviewed_price_until_gas_rises_past_it() {
    assert_eq!(top_up_price(100, None), 100);
    assert_eq!(top_up_price(99, Some(100)), 100);
    assert_eq!(top_up_price(120, Some(100)), 120);
}

/// The operator's levels: [`gas_reserve`] for [`GasRole::Operator`].
pub fn operator_reserve(balance_wei: alloy::primitives::U256, gas_price_wei: u128) -> GasReserve {
    gas_reserve(GasRole::Operator, balance_wei, gas_price_wei)
}

/// The plain sentence for a guardian that is protected but under its reserve.
/// Plain words: no units, no code.
pub const GUARDIAN_TOP_UP_ADVISORY: &str = "Your guardian can still pay for a pause, but its gas is below the usual reserve. A small top-up is advised; protection stays on.";

/// The plain sentence for an operator that can still act but is under its
/// reserve. Plain words: no units, no code.
pub const OPERATOR_TOP_UP_ADVISORY: &str = "Your agent can still pay for its next action, but its gas is below the usual reserve. A small top-up is advised.";

crate::produced_fact!(
    /// Does this key hold enough native gas for its role? Only
    /// [`gas_sufficiency`] can affirm it, so `get_onboarding_status` cannot
    /// re-derive "enough".
    GasSufficiency,
    absent = "this key's gas was never measured"
);

/// Is this balance enough for this role, at this price?
///
/// The same question [`key_gas_check`] answers for `verify_setup`, through the
/// same [`gas_floor_wei`]. `gas_price_wei` is `None` when the price could not be
/// read. Zero is decidable without a price (it pays for no transaction);
/// anything else with no price is undecided and says so.
pub fn gas_sufficiency(
    role: GasRole,
    balance_wei: alloy::primitives::U256,
    gas_price_wei: Option<u128>,
) -> GasSufficiency {
    match gas_price_wei {
        // A key is sufficient while it can pay for one unit of its job (a pause, an
        // action); the reserve under that is an advisory, not a finding.
        Some(p) => GasSufficiency(crate::truth::Tri::Known(
            gas_reserve(role, balance_wei, p).can_act(),
        )),
        None if balance_wei.is_zero() => GasSufficiency(crate::truth::Tri::Known(false)),
        None => GasSufficiency::unknown(
            "the gas price could not be read, so the floor is unknown and a non-zero balance \
             cannot be judged against it",
        ),
    }
}

/// Can this key actually pay to do its job? (the gas floor)
///
/// A funded key is not configuration: this measures whether the pause path
/// (guardian) or execution (operator) can actually broadcast. Siblings:
/// `market_data_check`, `watchdog_liveness_check`.
///
/// `None` when no key is resolvable: there is no key to fund, which is
/// `GuardianAuthorized`'s / `OperatorAuthorized`'s finding.
///
/// The role is an argument, and [`GasRole`] supplies the nouns. Unreadable is
/// undecided, zero fails at any price, non-zero with no price is undecided,
/// below one unit of the job (a pause, an action) fails, and under the reserve
/// is `ok` with an advisory ([`gas_reserve`]).
///
/// The floor is derived, never a hardcoded amount of ether: one unit is
/// `PAUSE_GAS_UNITS` / `ACTION_GAS_UNITS` × gas price, and the reserve is that ×
/// `PAUSE_RESERVE_MULTIPLE` / `OPERATOR_ACTION_RESERVE`. [`gas_floor_wei`] is
/// the only thing that decides how much is enough, and `get_onboarding_status`
/// calls it too.
pub fn key_gas_check(
    role: GasRole,
    key: Option<alloy::primitives::Address>,
    balance_wei: &crate::truth::Tri<alloy::primitives::U256>,
    gas_price_wei: &crate::truth::Tri<u128>,
    scoped_out: Option<String>,
) -> Option<Check> {
    use crate::truth::Tri;

    let key = key?;
    let noun = role.noun();
    let requirement = role.requirement().to_string();
    let (units, reserve) = role.units_and_reserve();
    let reserve_noun = role.reserve_noun();
    let fix = |detail: String| Fix {
        owner: Fixer::SafeOwner,
        action: format!(
            "send native gas to the {noun} {} — {}. {detail}",
            key.to_checksum(None),
            role.purpose()
        ),
        params: serde_json::json!({
            "role": noun,
            "address": key.to_checksum(None),
            "purpose": format!("gas for {reserve_noun}"),
        }),
        where_: "any wallet".into(),
    };

    let (status, detail, with_fix) = match balance_wei {
        // A failed read is not a poor key: `missing` would send an operator to fund a
        // key that may already be funded, and `ok` would hide the gap.
        Tri::Unknown(reason) => (
            CheckStatus::Unverified,
            format!("the {noun}'s balance could not be read: {reason}"),
            false,
        ),
        // Decidable without the gas price: nothing costs zero.
        Tri::Known(b) if b.is_zero() => (
            CheckStatus::Missing,
            format!(
                "the {noun} {} holds NO native balance, {}",
                key.to_checksum(None),
                role.cannot_act_at_all()
            ),
            true,
        ),
        Tri::Known(b) => match gas_price_wei {
            // Funded with something, and we cannot say whether it is enough.
            // Undecidable, and it must not round to either answer.
            Tri::Unknown(reason) => (
                CheckStatus::Unverified,
                format!(
                    "the {noun} holds {b} wei, but the current gas price could not be read \
                     ({reason}), so whether that is enough was NOT determined"
                ),
                false,
            ),
            // Both roles' two levels come from the one shared producer. Unable to pay for
            // one unit of the job is the finding; under the reserve is `ok` with a top-up
            // advisory, because the key still works.
            Tri::Known(price) => {
                let floor = gas_floor_wei(role, *price);
                let one = role.one_unit_wei(*price);
                let unit = role.unit_noun();
                match gas_reserve(role, *b, *price) {
                    GasReserve::CannotAct => (
                        CheckStatus::Missing,
                        format!(
                            "the {noun} {} holds {b} wei, less than one {unit} costs ({one} wei: \
                             {units} gas × {price} wei at the current price), so it cannot {}. \
                             Its full reserve is {floor} wei ({reserve} {reserve_noun})",
                            key.to_checksum(None),
                            role.cannot_now()
                        ),
                        true,
                    ),
                    GasReserve::BelowReserve => (
                        CheckStatus::Ok,
                        format!(
                            "the {noun} holds {b} wei: enough for one {unit} ({one} wei at the \
                             current price), below its {floor} wei reserve ({units} gas × \
                             {price} wei × {reserve} {reserve_noun}). ADVISORY: {} NOTE: this \
                             proves the key can PAY for one {unit} at the current gas price, {}",
                            role.top_up_advisory(),
                            role.ok_proves_nothing_about()
                        ),
                        false,
                    ),
                    GasReserve::Funded => (
                        CheckStatus::Ok,
                        format!(
                            "the {noun} holds {b} wei, at or above the {floor} wei floor. NOTE: \
                             this proves the key can PAY for {reserve} {reserve_noun} at the \
                             current gas price, {}",
                            role.ok_proves_nothing_about()
                        ),
                        false,
                    ),
                }
            }
        },
    };

    Some(Check {
        requirement,
        status,
        detail: detail.clone(),
        fix: with_fix.then(|| fix(detail)),
        out_of_scope: scoped_out,
    })
}

pub fn market_data_check(
    feed_packages: usize,
    fresh: &crate::truth::Tri<bool>,
    scoped_out: Option<String>,
) -> Option<Check> {
    if feed_packages == 0 {
        return None;
    }
    let requirement = "market_data_served".to_string();
    let (status, detail) = match fresh {
        crate::truth::Tri::Known(true) => (
            CheckStatus::Ok,
            format!("{feed_packages} feed-bearing package(s) serving fresh data"),
        ),
        crate::truth::Tri::Known(false) => (
            CheckStatus::Missing,
            format!(
                "NO fresh market data for {feed_packages} feed-bearing package(s). Staleness \
                 degrades to l2, so NOTHING can be opened — the machine is configured \
                 correctly and cannot increase. Exits, repayments and closes still run."
            ),
        ),
        crate::truth::Tri::Unknown(why) => (
            CheckStatus::Unverified,
            format!("could not determine whether market data is being served: {why}"),
        ),
    };
    Some(Check {
        requirement,
        status,
        detail,
        fix: matches!(status, CheckStatus::Missing).then(|| Fix {
            owner: Fixer::HostAgent,
            action: "inspect `get_market_context` for each package's last fetch error and usable \
                     data age, then `package_health` for access status. A serving endpoint alone \
                     does not prove fresh verified data. Correct credentials only for an absent \
                     credential or HTTP 401; HTTP 402 needs billing review; otherwise resolve \
                     the reported provider, signature, coverage or freshness failure"
                .to_string(),
            params: serde_json::json!({}),
            where_: "Orbit's tools".into(),
        }),
        out_of_scope: scoped_out,
    })
}

/// `verify_setup`'s verdict, retained so another surface can carry it rather
/// than approximate it.
///
/// `verify_setup` is ~170-210 chain reads, too costly for
/// `get_onboarding_status` (asked repeatedly, and run by `compose_root` as an
/// ordering gate). The status path therefore carries a real verdict when
/// `verify_setup` has produced one and says `unknown` with the reason when it
/// has not; it never approximates. The per-check [`cache`] cannot stand in: it
/// never stores a missing or `Unverified` check, so a verdict rebuilt from it
/// would bias toward `ready`.
#[derive(Debug, Clone)]
pub struct Verdict {
    /// `SetupReport::ready`, verbatim.
    pub ready: bool,
    /// When `verify_setup` produced it (unix seconds).
    pub at_unix: i64,
    /// The requirements that were not satisfied, so a carrier can say WHY
    /// rather than only that something is wrong.
    pub unsatisfied: Vec<String>,
    /// Third-party blockers, produced by [`third_party_blockers`] and carried
    /// rather than recomputed, like `ready`.
    pub third_party: Vec<(String, String, Option<String>)>,
}

impl Verdict {
    pub fn from_report(r: &SetupReport, now_unix: i64) -> Self {
        Self {
            ready: r.ready,
            at_unix: now_unix,
            unsatisfied: r
                .checks
                .iter()
                .filter(|c| c.out_of_scope.is_none() && c.status != CheckStatus::Ok)
                .map(|c| c.requirement.clone())
                .collect(),
            third_party: third_party_blockers(&r.checks),
        }
    }
}

/// How long a carried verdict may still be spoken for.
///
/// These facts move by transaction, so a verdict goes stale when it is being
/// watched most closely. Five minutes keeps a verdict from outliving the batch
/// that invalidates it by much; an expired verdict reports `unknown`, which
/// gates as not-ready.
pub const VERDICT_TTL_S: i64 = 300;

/// A readiness verdict that only [`carried_verdict`] can produce.
///
/// The field is private, so the only way to obtain one outside this module is to
/// call the producer; the classification of `setup_ready` as shared with
/// `SetupReport::ready` is then a property of the code.
///
/// ```compile_fail
/// // The entire point: a verdict cannot be forged. The field is private and
/// // there is no public constructor, so this does not compile.
/// use orbit_mcp::{setup::CarriedReadiness, truth::Tri};
/// let _forged = CarriedReadiness(Tri::Known(true));
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct CarriedReadiness(crate::truth::Tri<bool>);

impl Default for CarriedReadiness {
    /// The honest default: a facts object nobody ran `verify_setup` for has no
    /// verdict to carry. It cannot claim anything: `unknown` gates as not-ready.
    fn default() -> Self {
        Self(crate::truth::Tri::unknown(
            "verify_setup has not run for this safe, so readiness is not established",
        ))
    }
}

impl CarriedReadiness {
    /// Read the verdict. Reading is unrestricted; only MINTING is.
    pub fn as_tri(&self) -> &crate::truth::Tri<bool> {
        &self.0
    }

    /// Is this a definite yes? `unknown` is not, which is what keeps readiness
    /// fail-closed.
    pub fn is_true(&self) -> bool {
        self.0.is_true()
    }

    /// The escape hatch, deliberately narrow: test fixtures need facts at a chosen
    /// stage without running `verify_setup`. `#[cfg(test)]` keeps it out of every
    /// non-test build. Integration tests in `tests/` build `StageFacts` with
    /// `..Default::default()`, which yields the honest unknown.
    #[cfg(test)]
    pub fn for_test(t: crate::truth::Tri<bool>) -> Self {
        Self(t)
    }
}

/// What `setup_ready` may honestly say, given the last real verdict. Pure.
/// Never derived from anything other than a real [`Verdict`]: absent is
/// `unknown`, stale is `unknown`, and both name what to do about it.
pub fn carried_verdict(v: Option<&Verdict>, now_unix: i64) -> CarriedReadiness {
    use crate::truth::Tri;

    // What the onboarding stages do NOT cover, so "unknown" is actionable.
    const DELTA: &str = "the stages here cover funding, the mandate, the root and the feed — \
                         paused/suspended state, the three position loss caps, operator \
                         authorization, feed and swapper routes, and watchdog liveness are \
                         checked ONLY by verify_setup";

    let Some(v) = v else {
        return CarriedReadiness(Tri::unknown(format!(
            "verify_setup has not run for this safe, so readiness is not established. Run \
             verify_setup for the full verdict — {DELTA}"
        )));
    };
    let age = now_unix.saturating_sub(v.at_unix);
    // Inclusive of zero at the bottom: a negative age means the recorded time is
    // ahead of now (a clock that moved backwards) and must not mint an
    // eternally-young verdict.
    if !(0..=VERDICT_TTL_S).contains(&age) {
        return CarriedReadiness(Tri::unknown(format!(
            "verify_setup's last verdict for this safe is {age}s old (limit {VERDICT_TTL_S}s) and \
             these facts move by transaction, so it is no longer spoken for. Re-run verify_setup \
             — {DELTA}"
        )));
    }
    CarriedReadiness(Tri::Known(v.ready))
}

/// Render one fix as a plain-language step.
pub fn instruction_line(fix: &Fix) -> String {
    match fix.owner {
        // An action that already names its place stands alone, and a place that is
        // already "your …" takes no "the".
        Fixer::SafeOwner if fix.action.contains(fix.where_.as_str()) => fix.action.clone(),
        Fixer::SafeOwner if fix.where_.starts_with("your ") => {
            format!("In {}: {}", fix.where_, fix.action)
        }
        Fixer::SafeOwner => format!("In the {}: {}", fix.where_, fix.action),
        Fixer::HostAgent => format!("Host agent: {}", fix.action),
        Fixer::Makina => format!("Ask Makina (governance): {}", fix.action),
        Fixer::Curator => format!("Curator: {}", fix.action),
        Fixer::Provider => format!("Provider: {}", fix.action),
    }
}

/// Requirements reported with their owner fix but never scored against
/// `ready`, setup completeness or onboarding completion: Safe-health advice.
/// Labels as `requirements::label` renders them. The module waits are scored: a
/// wait of 0 is not ready.
pub const ADVISORY_REQUIREMENTS: &[&str] = &["safe_fallback_handler"];

/// Is this check advisory ([`ADVISORY_REQUIREMENTS`])?
pub fn is_advisory(c: &Check) -> bool {
    ADVISORY_REQUIREMENTS.contains(&c.requirement.as_str())
}

/// `(passed, total)` over the checks that score a post-state: every check
/// except the advisory ones, so Safe-health advice cannot turn a reviewed-batch
/// simulation "unverified".
pub fn postcondition_tally(checks: &[Check]) -> (usize, usize) {
    let scored = checks.iter().filter(|c| !is_advisory(c));
    let total = scored.clone().count();
    let passed = scored.filter(|c| c.status == CheckStatus::Ok).count();
    (passed, total)
}

/// The fix a `root_matches` check carries while an executed root update waits
/// for `finalize_root_update`. Shared with `probe` so `assemble` can find it.
pub const FINALIZE_PENDING_ACTION: &str = "call finalize_root_update for this Safe. Do not rotate the root: the owner already approved this update";

/// Is this the waiting `finalize_root_update` step?
fn awaits_finalize(c: &Check) -> bool {
    c.fix
        .as_ref()
        .is_some_and(|f| f.owner == Fixer::HostAgent && f.action == FINALIZE_PENDING_ACTION)
}

/// Assemble the final report from probed checks.
pub fn assemble(machine: &str, chain: &str, checks: Vec<Check>) -> SetupReport {
    // `ready` is a verdict on what this Safe is being configured FOR: a check
    // Orbit deliberately excluded from the owner batch is reported, not scored. An
    // advisory check (`ADVISORY_REQUIREMENTS`) is reported with its fix but never
    // scored.
    let in_scope = |c: &&Check| c.out_of_scope.is_none() && !is_advisory(c);
    // `.all()` on an empty iterator is `true`, so readiness requires having
    // actually checked something: a check that could not complete may not answer
    // with the reassuring value.
    let scored = checks.iter().filter(in_scope).count();
    let ready = scored > 0
        && checks
            .iter()
            .filter(in_scope)
            .all(|c| c.status == CheckStatus::Ok);
    let unverified: Vec<&Check> = checks
        .iter()
        .filter(in_scope)
        .filter(|c| c.status == CheckStatus::Unverified)
        .collect();
    // Advisory fixes are still offered: out-of-scope is the only exclusion.
    let mut fixes: Vec<&Check> = checks
        .iter()
        .filter(|c| c.out_of_scope.is_none())
        .filter(|c| c.status == CheckStatus::Missing && c.fix.is_some())
        .collect();
    // A waiting finalize goes first: the other checks still read the previous
    // rootfile, so they are only meaningful after it. Then stable grouping by
    // fixer rank; original order within a group.
    fixes.sort_by_key(|c| (!awaits_finalize(c), c.fix.as_ref().map(|f| f.owner)));
    let finalize_first = fixes.first().is_some_and(|c| awaits_finalize(c));
    // Dedupe the rendered list: three bridge lanes on one bridgeId each produce
    // their own `bridge_loss_cap` check but render one identical Safe-app
    // instruction. The checks stay per lane.
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let instructions: Vec<String> = fixes
        .iter()
        .map(|c| instruction_line(c.fix.as_ref().expect("filtered")))
        .filter(|line| seen.insert(line.clone()))
        .collect();
    let mut notes: Vec<String> = Vec::new();
    if finalize_first {
        notes.push(
            "an executed permission update is waiting: the next step is finalize_root_update. \
             Do not rotate the root back. The other steps are checked again after it"
                .to_string(),
        );
    }
    if !unverified.is_empty() {
        notes.push(format!(
            "could not verify {} check(s) ({}); ready=false means \"could not verify\", not \"misconfigured\" — retry when the RPC recovers",
            unverified.len(),
            unverified
                .iter()
                .map(|c| c.requirement.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    // Say why a not-Ok line did not move the verdict. Without this, `ready`
    // and the check list appear to contradict each other and the reader is
    // left to guess which one to believe.
    let excluded: Vec<&Check> = checks
        .iter()
        .filter(|c| c.out_of_scope.is_some() && c.status != CheckStatus::Ok)
        .collect();
    if !excluded.is_empty() {
        notes.push(format!(
            "{} requirement(s) are reported but NOT counted against readiness — they are \
             deliberately out of scope for this Safe and are excluded from the owner batch for \
             the same reason ({})",
            excluded.len(),
            excluded
                .iter()
                .map(|c| c.requirement.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let advisory: Vec<&Check> = checks
        .iter()
        .filter(|c| is_advisory(c) && c.status != CheckStatus::Ok)
        .collect();
    if !advisory.is_empty() {
        notes.push(format!(
            "{} advisory check(s) are reported with their fix but do NOT count against readiness ({})",
            advisory.len(),
            advisory
                .iter()
                .map(|c| c.requirement.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    // With no in-scope checks the notes vector is empty: say so, to distinguish
    // "I checked everything and it failed" from "I checked nothing at all".
    // `unrooted_report` covers the no-root case; this covers every other way the
    // check set can come back empty.
    if scored == 0 {
        notes.insert(
            0,
            format!(
                "NO CHECKS RAN — {} requirement(s) were derived for this safe, so `ready: false` \
                 here means NOTHING WAS VERIFIED, not that something failed. A safe with no \
                 declared requirements has nothing to check yet: install a package, or compose a \
                 root, and run verify_setup again",
                checks.len()
            ),
        );
    }
    let note = (!notes.is_empty()).then(|| notes.join(". "));
    SetupReport {
        machine: machine.into(),
        chain: chain.into(),
        ready,
        checks,
        instructions,
        note,
        package_warnings: Vec::new(),
        root_provenance: None,
        unrooted: None,
        verification_cost: None,
        activation_steps: None,
        containment: None,
    }
}

#[cfg(test)]
mod cc157_emergency_stop {
    use super::*;

    fn green() -> Check {
        Check {
            requirement: "not_paused".into(),
            status: CheckStatus::Ok,
            detail: "ok".into(),
            fix: None,
            out_of_scope: None,
        }
    }

    /// Everything else configured, heartbeat `never_beat`: not ready.
    #[test]
    fn a_watchdog_that_never_beat_makes_ready_false() {
        let mut checks = vec![green()];
        checks.push(watchdog_liveness_check(true, None, 180, None).expect("guardian resolvable"));
        let r = assemble("m", "base", checks);
        assert!(
            !r.ready,
            "a watchdog that has never run must not read as ready: {:?}",
            r.checks
        );
        let c = r
            .checks
            .iter()
            .find(|c| c.requirement == "watchdog_live")
            .unwrap();
        assert!(
            c.detail.contains("NEVER run"),
            "the reason must name the fact, not just fail: {}",
            c.detail
        );
        // Classified by who fixes it, as the tool does everywhere else.
        assert!(matches!(
            c.fix.as_ref().map(|f| f.owner),
            Some(Fixer::HostAgent)
        ));
    }

    /// Ran once, not running now. A different fact from never having run, and
    /// the operator needs to know which.
    #[test]
    fn a_stale_heartbeat_makes_ready_false_and_says_which() {
        let mut checks = vec![green()];
        checks.push(watchdog_liveness_check(true, Some(4_000), 180, None).unwrap());
        let r = assemble("m", "base", checks);
        assert!(!r.ready);
        let d = &r
            .checks
            .iter()
            .find(|c| c.requirement == "watchdog_live")
            .unwrap()
            .detail;
        assert!(d.contains("4000s ago"), "{d}");
        assert!(
            !d.contains("NEVER"),
            "stale must not be reported as never-run — they need different remedies: {d}"
        );
    }

    /// **NON-VACUITY.** Without this, a check that always returned
    /// not-ready would pass both assertions above.
    #[test]
    fn a_healthy_watchdog_still_makes_ready_true() {
        let mut checks = vec![green()];
        checks.push(watchdog_liveness_check(true, Some(12), 180, None).unwrap());
        let r = assemble("m", "base", checks);
        assert!(
            r.ready,
            "a live watchdog with everything else green IS ready: {:?}",
            r.checks
        );
    }

    /// No guardian means no pause path to be live, and `GuardianAuthorized`
    /// reports that. One gap must not read as two.
    #[test]
    fn no_guardian_produces_no_second_finding() {
        assert!(watchdog_liveness_check(false, None, 180, None).is_none());
    }

    /// `ready` claims the pause path is installed and its watchdog alive, never
    /// that a pause has been exercised. Stated in the output.
    #[test]
    fn the_readiness_output_states_what_ready_does_and_does_not_cover() {
        let c = watchdog_liveness_check(true, Some(3), 180, None).unwrap();
        assert!(matches!(c.status, CheckStatus::Ok));
        let d = c.detail.to_ascii_lowercase();
        assert!(
            d.contains("not that a pause would succeed"),
            "an OK must disclose the limit of what it proves: {}",
            c.detail
        );
        assert!(
            d.contains("process is alive"),
            "and name what it DOES prove, or the disclosure is just a disclaimer: {}",
            c.detail
        );
    }
}

/// The gas floor: an armed guardian with no gas.
///
/// A sibling of `market_data_check` and `watchdog_liveness_check`: it measures
/// whether the thing can actually run.
#[cfg(test)]
mod guardian_gas_floor {
    use super::*;
    use crate::truth::Tri;
    use alloy::primitives::{U256, address};

    const G: alloy::primitives::Address = address!("00000000000000000000000000000000000000a1");
    /// 1 gwei — an ordinary Base price, so the floor is a real number.
    const PRICE: u128 = 1_000_000_000;

    fn floor() -> U256 {
        U256::from(PAUSE_GAS_UNITS * PRICE * PAUSE_RESERVE_MULTIPLE)
    }

    fn check(balance: Tri<U256>, price: Tri<u128>) -> Check {
        key_gas_check(GasRole::Guardian, Some(G), &balance, &price, None)
            .expect("a guardian is resolvable")
    }

    /// Authorized on chain, watched by a live watchdog, and cannot pay to
    /// broadcast.
    #[test]
    fn an_unfunded_guardian_is_a_finding_before_first_use() {
        let c = check(Tri::Known(U256::ZERO), Tri::Known(PRICE));
        assert_eq!(c.status, CheckStatus::Missing);
        let fix = c
            .fix
            .clone()
            .expect("a refusal that knows the remedy must name it");
        assert!(
            fix.action.contains(&G.to_checksum(None)),
            "the address to send gas to has to BE in the instruction: {}",
            fix.action
        );

        // And it is scored: a finding that does not move `ready` is a comment.
        let r = assemble("m", "base", vec![green(), c]);
        assert!(!r.ready, "an unfunded emergency stop is not readiness");
    }

    /// **NON-VACUITY.** Without this, a check that always returned `missing`
    /// would pass the test above.
    #[test]
    fn a_funded_guardian_is_ready_and_says_what_that_proves() {
        let c = check(Tri::Known(floor()), Tri::Known(PRICE));
        assert_eq!(c.status, CheckStatus::Ok, "{}", c.detail);
        assert!(c.fix.is_none(), "nothing to fix");
        assert!(
            c.detail.contains("not that a pause would succeed"),
            "an OK must disclose the limit of what it proves, \
             because paying for a transaction is not the transaction working: {}",
            c.detail
        );
        assert!(
            assemble("m", "base", vec![green(), c]).ready,
            "a funded guardian with everything else green IS ready"
        );
    }

    /// Zero is decidable **without** the gas price — nothing costs zero — but
    /// a non-zero balance with no price is genuinely undecidable. Rounding
    /// that to either answer is the whole failure mode: `ok` hides it, and
    /// `missing` sends an operator to fund a key that may be fine.
    #[test]
    fn an_unpriceable_pause_is_undecided_but_zero_is_still_zero() {
        let unpriceable = check(Tri::Known(U256::from(1u64)), Tri::unknown("rpc down"));
        assert_eq!(unpriceable.status, CheckStatus::Unverified);
        assert!(
            unpriceable.detail.contains("NOT determined"),
            "it has to say the question went undecided: {}",
            unpriceable.detail
        );

        // Zero needs no price to be a finding.
        assert_eq!(
            check(Tri::Known(U256::ZERO), Tri::unknown("rpc down")).status,
            CheckStatus::Missing,
            "zero pays for no transaction at any price, so the floor need not be computable"
        );
    }

    /// A failed balance read is not a poor guardian: `missing` would send someone
    /// to fund a funded key, and `ok` would hide the gap.
    #[test]
    fn an_unreadable_balance_is_never_reported_as_unfunded() {
        let c = check(Tri::unknown("provider error"), Tri::Known(PRICE));
        assert_eq!(c.status, CheckStatus::Unverified);
        assert!(c.fix.is_none(), "there is nothing to fix until we can look");
    }

    /// The reserve is a multiple of one pause and is the advisory line, not the
    /// alarm. Affording one pause but not the reserve is protected (`ok`, with a
    /// plain top-up advisory); unable to afford one pause is the finding.
    #[test]
    fn one_pause_affordable_but_below_the_reserve_is_ok_with_an_advisory() {
        let one_pause = U256::from(PAUSE_GAS_UNITS * PRICE);
        assert!(one_pause < floor(), "precondition: the floor is a reserve");
        assert_eq!(one_pause, one_pause_wei(PRICE));
        let below = check(Tri::Known(one_pause), Tri::Known(PRICE));
        assert_eq!(below.status, CheckStatus::Ok, "{}", below.detail);
        assert!(below.fix.is_none());
        assert!(
            below.detail.contains(GUARDIAN_TOP_UP_ADVISORY),
            "{}",
            below.detail
        );
        assert!(assemble("m", "base", vec![green(), below]).ready);
        assert_eq!(guardian_reserve(one_pause, PRICE), GasReserve::BelowReserve);

        // One wei short of one pause cannot submit pause(): the real alert.
        let short = check(Tri::Known(one_pause - U256::from(1u64)), Tri::Known(PRICE));
        assert_eq!(short.status, CheckStatus::Missing, "{}", short.detail);
        assert!(short.fix.is_some());
        assert!(!assemble("m", "base", vec![green(), short]).ready);

        // And the reserve boundary is inclusive, so a guardian funded to
        // exactly the floor is not told to add more.
        let full = check(Tri::Known(floor()), Tri::Known(PRICE));
        assert_eq!(full.status, CheckStatus::Ok);
        assert!(!full.detail.contains("ADVISORY"), "{}", full.detail);
        assert_eq!(guardian_reserve(floor(), PRICE), GasReserve::Funded);
    }

    /// The floor tracks the chain, not a constant: a hardcoded amount of ether is
    /// wrong on a chain it was not picked for and wrong again when fees move.
    #[test]
    fn the_floor_is_priced_by_the_chain_rather_than_hardcoded() {
        let balance = floor(); // exactly enough at PRICE
        assert_eq!(
            check(Tri::Known(balance), Tri::Known(PRICE)).status,
            CheckStatus::Ok
        );
        // When gas doubles the same balance falls under the reserve (an advisory), and
        // once gas passes the reserve multiple it cannot pay for one pause (the
        // finding). Both lines move with the price.
        let doubled = check(Tri::Known(balance), Tri::Known(PRICE * 2));
        assert_eq!(doubled.status, CheckStatus::Ok);
        assert!(
            doubled.detail.contains("ADVISORY"),
            "the same balance stops clearing the floor when gas doubles — if this fails, the \
             floor is a constant wearing a formula: {}",
            doubled.detail
        );
        assert_eq!(
            check(
                Tri::Known(balance),
                Tri::Known(PRICE * (PAUSE_RESERVE_MULTIPLE + 1))
            )
            .status,
            CheckStatus::Missing
        );
    }

    /// The balance between the old hardcoded constant and the derived floor gets
    /// the same verdict from the function both surfaces call (`gas_floor_wei`).
    #[test]
    fn one_producer_decides_how_much_gas_is_enough() {
        /// A hardcoded floor, as a constant would hold it.
        const RETIRED_HARDCODED_FLOOR: u128 = 1_000_000_000_000_000; // 0.001

        let derived = gas_floor_wei(GasRole::Guardian, PRICE);
        assert!(
            derived < U256::from(RETIRED_HARDCODED_FLOOR),
            "precondition: the two figures must actually differ at this price, or this test \
             proves nothing — derived {derived}, retired {RETIRED_HARDCODED_FLOOR}"
        );

        // A balance between the derived floor and the hardcoded one.
        let between = derived + U256::from(1u64);
        assert!(between < U256::from(RETIRED_HARDCODED_FLOOR));
        assert_eq!(
            check(Tri::Known(between), Tri::Known(PRICE)).status,
            CheckStatus::Ok,
            "and there is now ONE answer, from the one function both surfaces call"
        );

        // The producer is a function of the price, not a constant, on both sides.
        assert_eq!(
            gas_floor_wei(GasRole::Guardian, PRICE) * U256::from(2u64),
            gas_floor_wei(GasRole::Guardian, PRICE * 2)
        );
    }

    /// No guardian, no second finding: `GuardianAuthorized` reports that gap and one
    /// gap must not read as two, as in `watchdog_liveness_check`.
    #[test]
    fn no_guardian_produces_no_second_finding() {
        assert!(
            key_gas_check(
                GasRole::Guardian,
                None,
                &Tri::Known(U256::ZERO),
                &Tri::Known(PRICE),
                None
            )
            .is_none()
        );
    }

    fn green() -> Check {
        Check {
            requirement: "not_paused".into(),
            status: CheckStatus::Ok,
            detail: "ok".into(),
            fix: None,
            out_of_scope: None,
        }
    }

    /// The operator is measured against its own floor, not the pause floor: a pause
    /// is 150k gas and a real execution ~1.2M (`writes::gas`, measured), so the
    /// guardian's five-pause reserve does not pay for a single action. Fails if the
    /// role is simplified away.
    #[test]
    fn the_guardians_whole_reserve_does_not_pay_for_one_operator_action() {
        let one_action = U256::from(ACTION_GAS_UNITS * PRICE);
        assert!(
            gas_floor_wei(GasRole::Guardian, PRICE) < one_action,
            "if this ever holds, the two roles could share a floor honestly — and until it does, \
             sharing one means the operator's floor is below the cost of acting once"
        );
        assert!(
            gas_floor_wei(GasRole::Operator, PRICE) >= one_action,
            "the operator's floor must at minimum cover the action it exists to pay for"
        );
    }

    /// The reserves answer different questions (retries of one event versus acting
    /// again after acting), so the multiples are separate.
    #[test]
    fn the_operators_reserve_is_not_a_copy_of_the_guardians() {
        assert_ne!(
            OPERATOR_ACTION_RESERVE, PAUSE_RESERVE_MULTIPLE,
            "the guardian's multiple covers RETRIES OF ONE EVENT at a spiked price; the \
             operator's covers acting again after it has acted. Equal numbers here mean one of \
             them was copied"
        );
        // The floor is a function of the price for both roles.
        for role in [GasRole::Guardian, GasRole::Operator] {
            assert_eq!(
                gas_floor_wei(role, PRICE) * U256::from(3u64),
                gas_floor_wei(role, PRICE * 3),
                "{role:?}'s floor must scale with the chain's price"
            );
        }
    }

    /// The operator's check is the same verdict logic and says operator things: a
    /// message about pausing would send the reader to the wrong key.
    #[test]
    fn an_unfunded_operator_is_a_finding_that_names_the_operator() {
        const OP: alloy::primitives::Address = address!("00000000000000000000000000000000000000b2");
        let c = key_gas_check(
            GasRole::Operator,
            Some(OP),
            &Tri::Known(U256::ZERO),
            &Tri::Known(PRICE),
            None,
        )
        .expect("an operator is resolvable");

        assert_eq!(c.status, CheckStatus::Missing);
        assert_eq!(c.requirement, "operator_funded");
        assert!(
            c.detail.contains("broadcast"),
            "the operator's failure is at BROADCAST, after approval and simulation — say so: {}",
            c.detail
        );
        assert!(
            !c.detail.contains("pause"),
            "this is the operator's finding, not the guardian's: {}",
            c.detail
        );
        let fix = c.fix.clone().expect("a known remedy must be named");
        assert!(
            fix.action.contains(&OP.to_checksum(None)),
            "the address to send gas to has to BE in the instruction: {}",
            fix.action
        );

        // Scored: a finding that does not move `ready` is a comment.
        let r = assemble("m", "base", vec![green(), c]);
        assert!(
            !r.ready,
            "an operator that cannot broadcast is not readiness"
        );
    }

    /// A balance between the two floors: enough to pause five times, nowhere near
    /// enough to operate.
    #[test]
    fn a_balance_can_be_enough_for_the_guardian_and_not_for_the_operator() {
        const OP: alloy::primitives::Address = address!("00000000000000000000000000000000000000b3");
        let between = gas_floor_wei(GasRole::Guardian, PRICE) + U256::from(1u64);
        assert!(
            between < one_action_wei(PRICE),
            "precondition: the guardian's whole reserve must not pay for one operator action \
             (the operator's alert line since the one-action fix), or this proves nothing"
        );

        assert_eq!(
            check(Tri::Known(between), Tri::Known(PRICE)).status,
            CheckStatus::Ok,
            "that balance funds a guardian"
        );
        assert_eq!(
            key_gas_check(
                GasRole::Operator,
                Some(OP),
                &Tri::Known(between),
                &Tri::Known(PRICE),
                None
            )
            .expect("resolvable")
            .status,
            CheckStatus::Missing,
            "and the SAME balance does not pay for one operator action — which is why one \
             closure judging both keys was wrong"
        );
    }

    /// An unreadable balance is never an unfunded key, and a readable balance with
    /// no price is undecided rather than rounded to the reassuring answer.
    #[test]
    fn the_operators_unknowns_do_not_round_to_funded_or_to_unfunded() {
        const OP: alloy::primitives::Address = address!("00000000000000000000000000000000000000b4");
        let case = |balance: Tri<U256>, price: Tri<u128>| {
            key_gas_check(GasRole::Operator, Some(OP), &balance, &price, None).expect("resolvable")
        };

        let unreadable = case(Tri::unknown("rpc down"), Tri::Known(PRICE));
        assert_eq!(unreadable.status, CheckStatus::Unverified);
        assert!(unreadable.fix.is_none(), "nothing to fix until we can look");

        let no_price = case(Tri::Known(U256::from(1u64)), Tri::unknown("no gas price"));
        assert_eq!(no_price.status, CheckStatus::Unverified);

        // But zero is decidable WITHOUT a price: nothing costs zero.
        assert_eq!(
            case(Tri::Known(U256::ZERO), Tri::unknown("no gas price")).status,
            CheckStatus::Missing,
            "zero pays for nothing at any price, so the floor need not be computable"
        );
    }
}

/// `StageState::Blocked` and `disposition: "blocked_on_third_party"` are driven
/// by `third_party_blockers`, produced from a report's `Missing` checks that
/// have an external fixer.
#[cfg(test)]
mod who_is_blocking {
    use super::*;

    fn check(requirement: &str, status: CheckStatus, owner: Option<Fixer>) -> Check {
        Check {
            requirement: requirement.into(),
            status,
            detail: "the detail".into(),
            fix: owner.map(|owner| Fix {
                owner,
                action: "do the thing".into(),
                params: serde_json::json!({}),
                where_: "somewhere".into(),
            }),
            out_of_scope: None,
        }
    }

    /// A Safe with no MakinaX module is blocked on Makina: Orbit has no creation
    /// route that succeeds.
    #[test]
    fn a_makina_owned_gap_becomes_a_blocker_that_names_makina() {
        let out = third_party_blockers(&[check(
            "module_exists",
            CheckStatus::Missing,
            Some(Fixer::Makina),
        )]);
        assert_eq!(out.len(), 1, "{out:?}");
        let (what, who, contact) = &out[0];
        assert_eq!(who, "makina");
        assert!(
            contact.is_some(),
            "a third-party stage MUST carry a way to ask"
        );
        // It has to name a stage, or `status()` cannot attach it to anything.
        assert!(
            what.contains("identity_ok"),
            "the blocker must name the stage it blocks: {what}"
        );
    }

    /// `blocked` never absorbs `unverified`: a requirement nobody could check is
    /// not blocked on a third party.
    #[test]
    fn an_unverified_check_is_never_a_third_party_blocker() {
        assert!(
            third_party_blockers(&[check(
                "module_exists",
                CheckStatus::Unverified,
                Some(Fixer::Makina),
            )])
            .is_empty(),
            "an unreadable check is an unknown, not an accusation"
        );
        // The same check as `Missing` does produce one.
        assert_eq!(
            third_party_blockers(&[check(
                "module_exists",
                CheckStatus::Missing,
                Some(Fixer::Makina),
            )])
            .len(),
            1
        );
    }

    /// The owner is not a third party: owner gaps are instructions, not blockers.
    #[test]
    fn an_owner_gap_is_an_instruction_and_not_a_blocker() {
        assert!(
            third_party_blockers(&[check(
                "module_exists",
                CheckStatus::Missing,
                Some(Fixer::SafeOwner),
            )])
            .is_empty()
        );
    }

    /// A requirement with no attributable stage produces nothing rather than a
    /// blocker that cannot attach.
    #[test]
    fn a_blocker_with_no_stage_is_not_emitted() {
        assert!(
            third_party_blockers(&[check(
                "bridge_encoder:1",
                CheckStatus::Missing,
                Some(Fixer::Makina),
            )])
            .is_empty(),
            "no stage to attach to — real gap, and giving it somewhere to land is its own unit"
        );
    }

    /// End to end: a report carrying a Makina-owned gap yields a `Verdict` whose
    /// blockers make the `blocked_on_third_party` disposition reachable.
    #[test]
    fn the_verdict_carries_the_blockers_so_the_other_surface_need_not_recompute() {
        let r = assemble(
            "m",
            "base",
            vec![check(
                "module_exists",
                CheckStatus::Missing,
                Some(Fixer::Makina),
            )],
        );
        let v = Verdict::from_report(&r, 0);
        assert!(!v.ready);
        assert_eq!(v.third_party.len(), 1, "{:?}", v.third_party);
        assert_eq!(v.third_party[0].1, "makina");
    }
}

/// `setup_ready` is verify_setup's verdict or nothing: `OnboardingStatus.ready`
/// is gated on it, so it must never carry a different fact such as the on-chain
/// root comparison.
#[cfg(test)]
mod carried_readiness {
    use super::*;
    use crate::truth::Tri;

    const NOW: i64 = 1_700_000_000;

    fn verdict(ready: bool, at: i64) -> Verdict {
        Verdict {
            ready,
            at_unix: at,
            unsatisfied: if ready {
                Vec::new()
            } else {
                vec!["not_paused".into()]
            },
            third_party: Vec::new(),
        }
    }

    /// With no real verdict there is no honest `true` and no honest `false`: "has
    /// not run" is neither.
    #[test]
    fn no_verdict_is_unknown_and_names_what_would_produce_one() {
        let t = carried_verdict(None, NOW);
        let Tri::Unknown(why) = t.as_tri() else {
            panic!("a verdict that was never produced cannot be Known: {t:?}");
        };
        assert!(
            why.contains("verify_setup"),
            "it must name the tool that would establish it: {why}"
        );
    }

    /// An `unknown` says what is uncovered: the checks that reach `ready` through
    /// no onboarding stage.
    #[test]
    fn the_unknown_names_the_facts_only_verify_setup_checks() {
        let carried = carried_verdict(None, NOW);
        let Tri::Unknown(why) = carried.as_tri() else {
            panic!("absent is unknown");
        };
        for uncovered in ["loss cap", "operator authorization", "watchdog"] {
            assert!(
                why.contains(uncovered),
                "the delta must name `{uncovered}`, or the reader cannot judge the gap: {why}"
            );
        }
    }

    /// A real verdict is carried verbatim, both ways.
    #[test]
    fn a_fresh_verdict_is_carried_in_both_directions() {
        assert_eq!(
            carried_verdict(Some(&verdict(true, NOW)), NOW).as_tri(),
            &Tri::Known(true)
        );
        assert_eq!(
            carried_verdict(Some(&verdict(false, NOW)), NOW).as_tri(),
            &Tri::Known(false)
        );
    }

    /// These facts move by transaction, so a verdict goes stale exactly when it is
    /// watched most closely. Stale must not keep speaking.
    #[test]
    fn a_stale_verdict_stops_being_spoken_for() {
        let old = verdict(true, NOW - VERDICT_TTL_S - 1);
        let t = carried_verdict(Some(&old), NOW);
        let Tri::Unknown(why) = t.as_tri() else {
            panic!("a verdict past its life cannot still claim ready: {t:?}");
        };
        assert!(why.contains("old"), "it must say it aged out: {why}");

        // One second inside the limit is still carried.
        assert_eq!(
            carried_verdict(Some(&verdict(true, NOW - VERDICT_TTL_S + 1)), NOW).as_tri(),
            &Tri::Known(true)
        );
    }

    /// A clock that jumped backwards must not mint an eternally-fresh verdict.
    /// `saturating_sub` would make a future timestamp look zero seconds old.
    #[test]
    fn a_verdict_from_the_future_is_not_fresh() {
        let t = carried_verdict(Some(&verdict(true, NOW + 60)), NOW);
        assert!(
            matches!(t.as_tri(), Tri::Unknown(_)),
            "a timestamp ahead of now is a broken clock, not a fresh verdict: {t:?}"
        );
    }

    /// The verdict records which requirements failed, so a carrier can say why;
    /// out-of-scope checks are excluded, as `assemble` excludes them from `ready`.
    #[test]
    fn the_verdict_records_what_was_unsatisfied_and_skips_out_of_scope() {
        let mut scoped_out = Check {
            requirement: "bridge_route".into(),
            status: CheckStatus::Missing,
            detail: "d".into(),
            fix: None,
            out_of_scope: Some("this Safe is not the bridge destination".into()),
        };
        let failing = Check {
            requirement: "not_paused".into(),
            status: CheckStatus::Missing,
            detail: "d".into(),
            fix: None,
            out_of_scope: None,
        };
        let ok = Check {
            requirement: "root_matches".into(),
            status: CheckStatus::Ok,
            detail: "d".into(),
            fix: None,
            out_of_scope: None,
        };
        let r = assemble("m", "base", vec![ok, failing, scoped_out.clone()]);
        let v = Verdict::from_report(&r, NOW);

        assert!(!v.ready);
        assert_eq!(
            v.unsatisfied,
            vec!["not_paused".to_string()],
            "an out-of-scope check does not count against `ready`, so it must not be reported as \
             a reason readiness failed"
        );

        // The same check in scope does get recorded.
        scoped_out.out_of_scope = None;
        let v2 = Verdict::from_report(&assemble("m", "base", vec![scoped_out]), NOW);
        assert_eq!(v2.unsatisfied, vec!["bridge_route".to_string()]);
    }
}

#[cfg(test)]
mod cc138_market_data {
    use super::*;
    use crate::truth::Tri;

    /// A machine on which no market data has been ingested is not ready: every
    /// check passing on-chain does not mean data arrives.
    #[test]
    fn verify_setup_does_not_report_ready_while_no_market_data_is_served() {
        let green = Check {
            requirement: "not_paused".into(),
            status: CheckStatus::Ok,
            detail: "ok".into(),
            fix: None,
            out_of_scope: None,
        };

        // With data serving, the same check set is ready.
        let mut checks = vec![green.clone()];
        checks.push(market_data_check(2, &Tri::Known(true), None).expect("a feed package exists"));
        let r = assemble("m", "base", checks);
        assert!(
            r.ready,
            "green checks + fresh data is ready: {:?}",
            r.checks
        );

        // Everything on-chain green, nothing being served.
        let mut checks = vec![green.clone()];
        checks.push(market_data_check(2, &Tri::Known(false), None).unwrap());
        let r = assemble("m", "base", checks);
        assert!(
            !r.ready,
            "a machine that cannot open a position is not ready, however green its config is"
        );
        let c = r
            .checks
            .iter()
            .find(|c| c.requirement == "market_data_served")
            .expect("the check is REPORTED, not merely counted");
        assert_eq!(c.status, CheckStatus::Missing);
        // Name the consequence: "nothing can be opened" rather than "no market
        // data". Do not pin `exit_only`: Hold and ExitOnly both deny increases at L2.
        assert!(c.detail.contains("cannot increase"), "{}", c.detail);
        assert!(c.detail.contains("l2"), "{}", c.detail);
        assert!(!c.detail.contains("exit_only"), "{}", c.detail);
        assert!(c.fix.is_some(), "and it carries an instruction");

        // A fact that could not be read is `unverified`, never Ok.
        let mut checks = vec![green.clone()];
        checks.push(market_data_check(2, &Tri::unknown("the feed cache is locked"), None).unwrap());
        let r = assemble("m", "base", checks);
        assert!(!r.ready);
        assert_eq!(
            r.checks
                .iter()
                .find(|c| c.requirement == "market_data_served")
                .unwrap()
                .status,
            CheckStatus::Unverified
        );
    }

    /// A machine that has never ingested a datum is not serving market data,
    /// whatever the mandate's `require_market_data` flag says: the flag governs
    /// whether staleness blocks (`staleness_tier(m, None)` is
    /// `StalenessTier::None` when it is off), not whether data is arriving.
    #[test]
    fn a_never_served_feed_is_not_fresh_however_inert_the_mandate_makes_it() {
        let c = market_data_check(1, &Tri::Known(false), None).unwrap();
        assert_eq!(
            c.status,
            CheckStatus::Missing,
            "never-served must score Missing — the producer decides `false`, and this pins that \
             `false` is not softened on the way through"
        );
        let r = assemble(
            "m",
            "base",
            vec![
                Check {
                    requirement: "not_paused".into(),
                    status: CheckStatus::Ok,
                    detail: "ok".into(),
                    fix: None,
                    out_of_scope: None,
                },
                c,
            ],
        );
        assert!(!r.ready);
    }

    /// A safe with no feed-bearing package has no market data to require, so it is
    /// not made permanently not-ready.
    #[test]
    fn a_safe_with_no_feed_package_is_not_held_to_a_feed() {
        assert!(market_data_check(0, &Tri::Known(false), None).is_none());
        let r = assemble(
            "m",
            "base",
            vec![Check {
                requirement: "not_paused".into(),
                status: CheckStatus::Ok,
                detail: "ok".into(),
                fix: None,
                out_of_scope: None,
            }],
        );
        assert!(r.ready);
    }

    /// The read-only build cannot evaluate the mandate's staleness thresholds: the
    /// check is still reported but not scored, since counting an un-evaluatable
    /// check would make every read-only install permanently not-ready.
    #[test]
    fn an_unevaluatable_check_is_reported_and_not_scored() {
        let c = market_data_check(
            2,
            &Tri::unknown("read-only build has no policy engine"),
            Some("the read-only build cannot evaluate this".into()),
        )
        .unwrap();
        let r = assemble(
            "m",
            "base",
            vec![
                Check {
                    requirement: "not_paused".into(),
                    status: CheckStatus::Ok,
                    detail: "ok".into(),
                    fix: None,
                    out_of_scope: None,
                },
                c,
            ],
        );
        assert!(
            r.ready,
            "an out-of-scope check does not count against ready"
        );
        assert!(
            r.checks
                .iter()
                .any(|c| c.requirement == "market_data_served"),
            "but it is still reported"
        );
    }
}

#[cfg(test)]
mod cc131_u2_empty_verdict {
    use super::*;

    /// `ready: false` with an empty check set must say that nothing was verified,
    /// to distinguish "I checked everything and it failed" from "I checked
    /// nothing".
    #[test]
    fn an_empty_check_set_says_nothing_was_verified() {
        let r = assemble("my-safe", "base", Vec::new());
        assert!(!r.ready, "no evidence is never ready");
        let note = r.note.unwrap_or_default();
        assert!(
            note.contains("NO CHECKS RAN"),
            "an empty verdict must say it is empty: {note:?}"
        );
        assert!(
            note.contains("NOTHING WAS VERIFIED"),
            "the reader must be able to tell this from a failure: {note:?}"
        );
    }

    /// A report that did check something must not announce an absence of evidence.
    #[test]
    fn a_report_that_checked_something_does_not_claim_it_checked_nothing() {
        let ok = Check {
            requirement: "something".into(),
            status: CheckStatus::Ok,
            detail: "verified".into(),
            fix: None,
            out_of_scope: None,
        };
        let r = assemble("my-safe", "base", vec![ok]);
        assert!(r.ready, "one passing in-scope check is a real pass");
        assert!(
            !r.note.clone().unwrap_or_default().contains("NO CHECKS RAN"),
            "a report with evidence must not announce an absence of it: {:?}",
            r.note
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(req: &str, status: CheckStatus, fix: Option<Fix>) -> Check {
        Check {
            requirement: req.into(),
            status,
            detail: "d".into(),
            fix,
            out_of_scope: None,
        }
    }
    fn fix(owner: Fixer, action: &str, where_: &str) -> Fix {
        Fix {
            owner,
            action: action.into(),
            params: serde_json::json!({}),
            where_: where_.into(),
        }
    }

    #[test]
    fn ready_only_when_all_ok() {
        let r = assemble("m", "base", vec![check("a", CheckStatus::Ok, None)]);
        assert!(r.ready);
        let r = assemble(
            "m",
            "base",
            vec![
                check("a", CheckStatus::Ok, None),
                check("b", CheckStatus::Unverified, None),
            ],
        );
        assert!(!r.ready);
        assert!(r.note.as_deref().unwrap().contains("could not verify"));
        assert!(
            r.instructions.is_empty(),
            "unverified is NOT an instruction"
        );
    }

    #[test]
    fn a_waiting_finalize_is_the_first_step_and_nothing_rotates_back() {
        let r = assemble(
            "m",
            "base",
            vec![
                check(
                    "recipient",
                    CheckStatus::Missing,
                    Some(fix(
                        Fixer::SafeOwner,
                        "addRecipient(1, 0xe599…8E44)",
                        "Makina Safe app",
                    )),
                ),
                check(
                    "root_matches",
                    CheckStatus::Missing,
                    Some(fix(Fixer::HostAgent, FINALIZE_PENDING_ACTION, "host agent")),
                ),
            ],
        );
        assert!(!r.ready);
        assert_eq!(r.instructions.len(), 2);
        assert!(
            r.instructions[0].starts_with("Host agent: call finalize_root_update"),
            "{}",
            r.instructions[0]
        );
        assert!(
            r.instructions
                .iter()
                .all(|i| !i.contains("setAllowedInstrRoot")),
            "{:?}",
            r.instructions
        );
        assert!(
            r.note
                .as_deref()
                .unwrap()
                .contains("next step is finalize_root_update")
        );
        // Without a waiting finalize the order and notes are unchanged.
        let plain = assemble(
            "m",
            "base",
            vec![check(
                "recipient",
                CheckStatus::Missing,
                Some(fix(
                    Fixer::SafeOwner,
                    "addRecipient(1, 0xe599…8E44)",
                    "Makina Safe app",
                )),
            )],
        );
        assert!(
            plain
                .note
                .as_deref()
                .is_none_or(|n| !n.contains("finalize_root_update"))
        );
    }

    #[test]
    fn instructions_grouped_by_fixer_in_order() {
        let r = assemble(
            "m",
            "base",
            vec![
                check(
                    "route",
                    CheckStatus::Missing,
                    Some(fix(
                        Fixer::Makina,
                        "register the Across WETH route",
                        "Makina governance",
                    )),
                ),
                check(
                    "recipient",
                    CheckStatus::Missing,
                    Some(fix(
                        Fixer::SafeOwner,
                        "addRecipient(1, 0xe599…8E44)",
                        "Makina Safe app",
                    )),
                ),
                check(
                    "instr",
                    CheckStatus::Missing,
                    Some(fix(
                        Fixer::Curator,
                        "publish a rootfile including the bridge instruction, then rotate the root",
                        "rootfile",
                    )),
                ),
            ],
        );
        assert!(!r.ready);
        assert_eq!(r.instructions.len(), 3);
        assert!(
            r.instructions[0].starts_with("In the Makina Safe app:"),
            "{}",
            r.instructions[0]
        );
        assert!(
            r.instructions[1].starts_with("Ask Makina (governance)"),
            "{}",
            r.instructions[1]
        );
        assert!(
            r.instructions[2].starts_with("Curator:"),
            "{}",
            r.instructions[2]
        );
    }

    #[test]
    fn serde_shapes() {
        let f = fix(Fixer::SafeOwner, "a", "w");
        let v = serde_json::to_value(&f).unwrap();
        assert_eq!(v["owner"], "safe_owner");
        assert!(v.get("where").is_some(), "where_ must serialize as `where`");
        let c = check("x", CheckStatus::Unverified, None);
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["status"], "unverified");
        assert!(v.get("fix").is_none(), "fix skipped when None");
    }

    /// Identical rendered instructions collapse to one.
    ///
    /// Three bridge lanes on one bridgeId each yield their own `bridge_loss_cap`
    /// check but one identical Safe-app action. The checks stay; the list
    /// dedupes.
    #[test]
    fn identical_instructions_are_not_repeated() {
        let same = || {
            Some(fix(
                Fixer::SafeOwner,
                "setMaxBridgeLossBps(1, 3)",
                "Makina Safe app",
            ))
        };
        let r = assemble(
            "m",
            "base",
            vec![
                check("bridge_loss_cap:1:a", CheckStatus::Missing, same()),
                check("bridge_loss_cap:1:b", CheckStatus::Missing, same()),
                check("bridge_loss_cap:1:c", CheckStatus::Missing, same()),
                check(
                    "operator",
                    CheckStatus::Missing,
                    Some(fix(Fixer::SafeOwner, "addOperator(0x…)", "Makina Safe app")),
                ),
            ],
        );
        assert_eq!(
            r.instructions.len(),
            2,
            "one loss-cap line plus the operator line: {:?}",
            r.instructions
        );
        // The per-lane checks are all still reported: dedupe is a rendering concern.
        assert_eq!(r.checks.len(), 4);
        assert!(!r.ready);
    }
}

#[cfg(test)]
mod advisory_tests {
    use super::*;

    fn c(req: &str, status: CheckStatus, fix: Option<Fix>) -> Check {
        Check {
            requirement: req.into(),
            status,
            detail: "d".into(),
            fix,
            out_of_scope: None,
        }
    }

    /// An advisory check is reported with its owner fix, but it never changes
    /// `ready`, in either direction.
    #[test]
    fn an_advisory_check_is_reported_with_its_fix_but_never_scored() {
        let fix = Fix {
            owner: Fixer::SafeOwner,
            action: "setFallbackHandler(0xfd0732Dc9E303f09fCEf3a7388Ad10A83459Ec99) — the Safe calls itself".into(),
            params: serde_json::json!({}),
            where_: "Safe app".into(),
        };
        let r = assemble(
            "m",
            "base",
            vec![
                c("not_paused", CheckStatus::Ok, None),
                c("safe_fallback_handler", CheckStatus::Missing, Some(fix)),
            ],
        );
        assert!(
            r.ready,
            "a missing advisory check does not make the Safe not-ready"
        );
        assert_eq!(r.instructions.len(), 1, "but its fix is offered");
        assert!(
            r.note.as_deref().unwrap_or("").contains("advisory"),
            "{:?}",
            r.note
        );
        let only = assemble(
            "m",
            "base",
            vec![c("safe_fallback_handler", CheckStatus::Ok, None)],
        );
        assert!(
            !only.ready,
            "an advisory check alone is not evidence of readiness"
        );
    }

    /// The reviewed-batch simulation (`finalize_setup`) scores every derived check:
    /// an advisory one must not turn a reviewed batch "unverified", in either
    /// state.
    #[test]
    fn the_postcondition_tally_leaves_advisory_checks_out() {
        let checks = vec![
            c("not_paused", CheckStatus::Ok, None),
            c("safe_fallback_handler", CheckStatus::Missing, None),
        ];
        assert_eq!(postcondition_tally(&checks), (1, 1));
        let checks = vec![
            c("not_paused", CheckStatus::Missing, None),
            c("safe_fallback_handler", CheckStatus::Ok, None),
        ];
        assert_eq!(
            postcondition_tally(&checks),
            (0, 1),
            "a real gap still counts"
        );
        let checks = vec![
            c("not_paused", CheckStatus::Ok, None),
            c("safe_fallback_handler", CheckStatus::Unverified, None),
        ];
        assert_eq!(postcondition_tally(&checks), (1, 1));
    }
}
