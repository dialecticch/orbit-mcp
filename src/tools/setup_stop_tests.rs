//! Tests for how `run_quick_setup` words its stop at the mandate step
//! and at a package that needs a higher plan. Kept beside `write_tools.rs` rather than inside it.
use super::quick_setup_stop_and_next;
use crate::onboard::quick_setup::QuickSetupState;
use crate::onboard::runner::{RunReport, StopKind};

fn at_the_mandate(generation: serde_json::Value) -> (Option<String>, String) {
    let instruction =
        crate::onboard::quick_setup::owner_ceremony_instruction(QuickSetupState::MandateSigned);
    let report = RunReport {
        chain: "hyperevm".into(),
        reached: QuickSetupState::ProposerSet,
        lines: vec![instruction.clone()],
        stopped: Some(instruction),
        stopped_state: Some(QuickSetupState::MandateSigned),
        stop_kind: Some(StopKind::NeedsPerson),
        complete: false,
        safe: None,
        module: None,
        deploy_block: None,
    };
    let (stopped, _, next) = quick_setup_stop_and_next(
        &report,
        None,
        "hyperevm",
        &serde_json::json!({"machine": "hyperevm-safe", "mandate_generation": generation}),
        Some("hyperevm-safe"),
    );
    (stopped, next)
}

/// A run that stops at the mandate while no proposal exists asks
/// nobody to sign. It asks only for the answers that are missing, then names
/// propose_global_mandate and the present call.
#[test]
fn no_proposal_means_nothing_to_sign_and_names_the_real_step() {
    let (stopped, next) = at_the_mandate(serde_json::json!({
        "generated": false, "never_asked": ["preset"], "why": "never asked"
    }));
    let stopped = stopped.unwrap();
    assert_eq!(
        stopped,
        crate::onboard::corridor::mandate_not_drafted_stop()
    );
    assert!(
        !stopped.to_lowercase().contains("sign the mandate"),
        "{stopped}"
    );
    for step in [
        "how much value",
        "which preset",
        "propose_global_mandate",
        "present_mandate_for_signing",
    ] {
        assert!(next.contains(step), "{step}: {next}");
    }
    assert!(
        next.find("propose_global_mandate") < next.find("present_mandate_for_signing"),
        "{next}"
    );
}

/// Answers that are recorded are not asked for again when the draft failed for another reason:
/// the reason is said instead.
#[test]
fn a_failed_draft_says_why_and_asks_nothing_again() {
    let (stopped, next) = at_the_mandate(serde_json::json!({
        "generated": false, "why": "the package's market couldn't be read."
    }));
    assert_eq!(
        stopped.unwrap(),
        crate::onboard::corridor::mandate_not_drafted_stop()
    );
    assert!(
        next.starts_with(
            "Orbit couldn't draft the limits: the package's market couldn't be read. Fix that"
        ),
        "{next}"
    );
    assert!(next.contains("run_quick_setup"), "{next}");
    for asked in ["four profile questions", "how much value", "which preset"] {
        assert!(!next.contains(asked), "{asked}: {next}");
    }
}

/// A proposal that is already pending keeps the signing stop and
/// names the present call; a drafted one keeps the two-signature sitting.
#[test]
fn a_pending_or_drafted_proposal_keeps_the_signing_stop() {
    let (stopped, next) =
        at_the_mandate(serde_json::json!({"generated": false, "pending_id": "p-1"}));
    assert!(stopped.unwrap().contains("present_mandate_for_signing"));
    assert_eq!(next, crate::onboard::corridor::mandate_pending_next());
    let (_, next) = at_the_mandate(serde_json::json!({"generated": true}));
    assert!(!next.contains("four profile questions"), "{next}");
}

/// A selected package refused for its plan is the stop, with the
/// plan and the quote call; nothing else is claimed.
#[test]
fn a_package_that_needs_a_higher_plan_is_the_stop() {
    let report = RunReport {
        chain: "hyperevm".into(),
        reached: QuickSetupState::ProposerSet,
        lines: vec![],
        stopped: None,
        stopped_state: None,
        stop_kind: None,
        complete: false,
        safe: None,
        module: None,
        deploy_block: None,
    };
    let (_, data) = crate::onboard::paid_progress::plan_required_refusal(
        "dialectic/hyperliquid-perps",
        "pro",
        "hyperevm-safe",
    )
    .unwrap();
    let corridor = serde_json::json!({"machine": "hyperevm-safe", "packages": [
        {"package_id": "dialectic/starter-kit", "already": true},
        {"package_id": "dialectic/hyperliquid-perps", "ok": false, "plan_required": data},
    ]});
    let (stopped, code, next) =
        quick_setup_stop_and_next(&report, None, "hyperevm", &corridor, Some("hyperevm-safe"));
    assert_eq!(code, Some("plan_required"));
    let stopped = stopped.unwrap();
    assert!(stopped.contains("needs the pro plan"));
    // `plan_required` also covers an issuer that could not
    // be reached, so the stop must not claim the Safe lacks the plan.
    assert!(
        !stopped.to_lowercase().contains("doesn't have"),
        "{stopped}"
    );
    assert!(stopped.contains("could not be confirmed"), "{stopped}");
    assert!(
        next.contains("present_subscription_quote with tier=pro"),
        "{next}"
    );
    assert!(next.contains("hyperevm-safe"), "{next}");
}

/// `plan_required`'s data is the same whether the
/// Safe truly lacks the plan or the issuer could not be reached while the
/// owner already pays for it (a curator outage); the corridor records no
/// separate cause. `next` must read get_billing_status before any quote
/// call, so a re-run during an outage does not send an owner who is already
/// on the plan to pay for it again.
#[test]
fn an_unconfirmed_plan_is_checked_before_a_quote_is_offered() {
    let report = RunReport {
        chain: "hyperevm".into(),
        reached: QuickSetupState::ProposerSet,
        lines: vec![],
        stopped: None,
        stopped_state: None,
        stop_kind: None,
        complete: false,
        safe: None,
        module: None,
        deploy_block: None,
    };
    let (_, data) = crate::onboard::paid_progress::plan_required_refusal(
        "dialectic/hyperliquid-perps",
        "pro",
        "hyperevm-safe",
    )
    .unwrap();
    let corridor = serde_json::json!({"machine": "hyperevm-safe", "packages": [
        {"package_id": "dialectic/hyperliquid-perps", "ok": false, "plan_required": data},
    ]});
    let (stopped, code, next) =
        quick_setup_stop_and_next(&report, None, "hyperevm", &corridor, Some("hyperevm-safe"));
    assert_eq!(code, Some("plan_required"));
    let stopped = stopped.unwrap();
    assert!(
        !stopped.to_lowercase().contains("doesn't have"),
        "{stopped}"
    );
    assert!(stopped.contains("could not be confirmed"), "{stopped}");
    assert!(
        next.find("get_billing_status") < next.find("present_subscription_quote"),
        "the guard must come before the quote call: {next}"
    );
    assert!(next.contains("rather than paying twice"), "{next}");
}

/// A chosen paid package waiting for its code's plan reaches the
/// run's answer as a waiting stop with its code, never "installation failed".
#[test]
fn a_paid_package_waiting_for_its_access_is_a_waiting_stop_with_its_code() {
    let report = RunReport {
        chain: "base".into(),
        reached: QuickSetupState::ProposerSet,
        lines: vec![],
        stopped: None,
        stopped_state: Some(QuickSetupState::BatchProposed),
        stop_kind: None,
        complete: false,
        safe: None,
        module: None,
        deploy_block: None,
    };
    let refusal = crate::tools::package_tools::paid_access_pending(
        "dialectic/orbit-basic",
        "Orbit Basic",
        Some("basic"),
    );
    let row =
        super::waiting_for_paid_access_row("dialectic/orbit-basic", refusal.data.as_ref().unwrap());
    assert!(
        row.get("ok").is_none() && row.get("error").is_none(),
        "{row}"
    );
    assert_eq!(row["code"], "paid_access_pending");
    assert_eq!(row["retry"], true);
    assert_eq!(row["min_tier"], "basic");
    let corridor = serde_json::json!({"machine": "base-safe", "packages": [
        {"package_id": "dialectic/starter-kit", "already": true}, row],
        "composed": {"skipped": true}});
    assert!(super::preparation_failure_next(&corridor).is_none());
    let (stopped, code, next) =
        quick_setup_stop_and_next(&report, None, "base", &corridor, Some("base-safe"));
    assert_eq!(code, Some("paid_access_pending"));
    let stopped = stopped.unwrap();
    assert!(
        !stopped.contains("failed") && !stopped.contains('_'),
        "{stopped}"
    );
    assert!(next.contains("run_quick_setup again"), "{next}");
}
