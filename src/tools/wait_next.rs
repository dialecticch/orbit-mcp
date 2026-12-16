//! What an agent does while an action waits for review, and after.
//!
//! When a review wait ends, Orbit carries the action out itself: a veto-window
//! item at its time unless someone objects, an explicit-approval item once the
//! owner approves. The answers that start or report a wait say so in `wait`:
//! when Orbit acts, not to send it again, and the one check to make afterwards.
//! Text and fields only; nothing about how the review runs changes.
use serde_json::{Value, json};

use crate::indexer::PendingConfirmation;

/// The sentence for a veto-window item, with its time.
pub(crate) fn veto_window_sentence(at: &str) -> String {
    format!(
        "Orbit carries this out itself at {at} unless someone objects first. Don't send it again. \
         Check the result once after that time with get_confirmation."
    )
}

/// The sentence for an item that waits for the owner's approval.
pub(crate) const APPROVAL_SENTENCE: &str = "Orbit carries this out itself once the owner approves it. Don't send it again. Check the result once with get_confirmation after the owner says they approved.";

/// `wait` for a review that is still pending on a live target; `None` for a
/// practice run or a review that has ended.
pub(crate) fn wait_for(pending: &PendingConfirmation) -> Option<Value> {
    if pending.status != "pending" || pending.target == "dev" {
        return None;
    }
    let check = json!({"tool": "get_confirmation", "args": {"pending_id": pending.id}});
    match (pending.mode.as_str(), pending.resolve_after) {
        ("veto_window", Some(at)) => {
            let when = chrono::DateTime::from_timestamp(at, 0)
                .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
                .unwrap_or_else(|| at.to_string());
            Some(json!({
                "orbit_acts_at_unix": at,
                "orbit_acts_at": when,
                "send_again": false,
                "check_after_unix": at,
                "check": check,
                "next": veto_window_sentence(&when),
            }))
        }
        _ => Some(json!({
            "orbit_acts_when": "owner_approves",
            "send_again": false,
            "check": check,
            "next": APPROVAL_SENTENCE,
        })),
    }
}

/// Adds `wait` to an `execute_action` answer that queued a review.
#[cfg_attr(not(feature = "write"), allow(dead_code))]
pub(crate) fn add_wait(value: &mut Value, store: &std::sync::Mutex<crate::indexer::IndexerStore>) {
    if value["status"] != "pending_confirmation" {
        return;
    }
    let Some(id) = value["pending_id"].as_str() else {
        return;
    };
    let pending = store
        .lock()
        .ok()
        .and_then(|s| s.get_pending(id).ok().flatten());
    if let Some(wait) = pending.as_ref().and_then(wait_for) {
        value["wait"] = wait;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(
        mode: &str,
        resolve_after: Option<i64>,
        status: &str,
        target: &str,
    ) -> PendingConfirmation {
        PendingConfirmation {
            id: "pc_1".into(),
            machine: "demo".into(),
            call_spec_json: "{}".into(),
            summary_json: "{}".into(),
            sim_json: "{}".into(),
            reason: "over the review threshold".into(),
            initiator: "agent".into(),
            created_unix: 1_000,
            expires_unix: 90_000,
            status: status.into(),
            result_json: None,
            mode: mode.into(),
            resolve_after,
            target: target.into(),
        }
    }

    #[test]
    fn a_veto_window_says_when_orbit_acts_and_the_one_check() {
        let w = wait_for(&pending(
            "veto_window",
            Some(1_800_000_000),
            "pending",
            "mainnet",
        ))
        .unwrap();
        assert_eq!(w["orbit_acts_at_unix"], 1_800_000_000);
        assert_eq!(w["orbit_acts_at"], "2027-01-15T08:00:00Z");
        assert_eq!(w["send_again"], false);
        assert_eq!(w["check"]["tool"], "get_confirmation");
        assert_eq!(w["check"]["args"]["pending_id"], "pc_1");
        let next = w["next"].as_str().unwrap();
        assert!(next.contains("2027-01-15T08:00:00Z"), "{next}");
        assert!(next.contains("Don't send it again"), "{next}");
    }

    #[test]
    fn an_approval_wait_has_no_time_and_a_practice_run_or_ended_review_has_no_wait() {
        let w = wait_for(&pending("explicit_approval", None, "pending", "mainnet")).unwrap();
        assert_eq!(w["orbit_acts_when"], "owner_approves");
        assert!(w.get("orbit_acts_at").is_none());
        assert_eq!(w["next"], APPROVAL_SENTENCE);
        assert!(wait_for(&pending("veto_window", Some(5), "pending", "dev")).is_none());
        for ended in ["executed", "objected", "expired", "executing"] {
            assert!(wait_for(&pending("veto_window", Some(5), ended, "mainnet")).is_none());
        }
    }

    #[test]
    fn the_execute_answer_gets_the_wait_from_its_saved_review() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::indexer::IndexerStore::open(&dir.path().join("i.db")).unwrap();
        store
            .insert_pending(&pending(
                "veto_window",
                Some(1_800_000_000),
                "pending",
                "mainnet",
            ))
            .unwrap();
        let store = std::sync::Mutex::new(store);
        let mut v = json!({"status": "pending_confirmation", "pending_id": "pc_1", "reason": "r", "approve_hint": "h"});
        add_wait(&mut v, &store);
        assert_eq!(v["wait"]["orbit_acts_at_unix"], 1_800_000_000);
        // An executed answer is left alone.
        let mut done = json!({"status": "executed", "pending_id": "pc_1"});
        add_wait(&mut done, &store);
        assert!(done.get("wait").is_none());
    }
}
