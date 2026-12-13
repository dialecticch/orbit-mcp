//! The agent-facing hint for a queued review, on the live target. The fork e2e
//! runs on the dev target and only sees the practice-run sentence; these pin the
//! live strings.

use super::{ExecTarget, approve_hint, review_hint};
use crate::policy::mandate::ReviewMode;

#[test]
fn a_live_veto_window_review_says_when_it_executes_and_how_to_object() {
    let hint = review_hint(
        ReviewMode::VetoWindow,
        Some(1_800_000_123),
        &ExecTarget::Mainnet,
    );
    assert_eq!(
        hint,
        "veto window: executes automatically at unix 1800000123 unless an objection is \
         recorded (record_review_outcome or the owner page)"
    );
    assert!(!hint.contains("Practice run"), "{hint}");
}

#[test]
fn a_live_explicit_review_says_it_will_not_execute_and_how_to_approve() {
    let hint = review_hint(ReviewMode::ExplicitApproval, None, &ExecTarget::Mainnet);
    assert_eq!(
        hint,
        format!(
            "explicit approval required: will NOT execute until the owner approves it with \
             their wallet's signature (record_review_outcome with the user's quoted reply asks \
             for it, or the owner page). {}",
            approve_hint()
        )
    );
    // The owner page's address never reaches the agent.
    assert!(
        !hint.contains("http://") && !hint.contains("127.0.0.1"),
        "{hint}"
    );
}

#[test]
fn a_dev_target_review_is_a_practice_run_in_either_mode() {
    for mode in [ReviewMode::VetoWindow, ReviewMode::ExplicitApproval] {
        let hint = review_hint(mode, Some(1), &ExecTarget::Dev);
        assert!(
            hint.starts_with("Practice run: on the live Safe"),
            "{mode:?}: {hint}"
        );
        assert!(!hint.contains("executes automatically") && !hint.contains("will NOT execute"));
    }
}

/// The queued-review return path builds its hint through `review_hint`, so
/// the strings above are the ones an agent gets.
#[test]
fn the_pending_confirmation_path_uses_review_hint() {
    let src = include_str!("mod.rs");
    let at = src
        .match_indices("return Ok(ExecOutcome::PendingConfirmation {")
        .map(|(i, _)| i)
        .find(|&i| {
            src[i..]
                .lines()
                .nth(1)
                .is_some_and(|l| l.trim() == "pending_id: id,")
        })
        .expect("the queued-review return");
    let before = &src[at.saturating_sub(400)..at];
    assert!(
        before.contains("review_hint(*mode, resolve_after, &core.target)"),
        "the queued-review path no longer builds its hint with review_hint"
    );
}
