//! A restriction Orbit holds (a removed package, unreadable package records)
//! refuses in its own plain words, never with the feed-poller remedy.

use super::*;
use crate::packages::retired::{REMOVED_NO_DATA_REASON, REMOVED_REASON, UNREADABLE_REASON};

#[test]
fn a_held_caution_has_its_own_plain_words() {
    let inc = f(100);
    for reason in [REMOVED_NO_DATA_REASON, REMOVED_REASON] {
        let r = evaluate_with_severity_reason(
            &mandate(),
            &facts(&inc, Some(100)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Caution,
            Some(reason),
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("severity.held"));
        let msg = format!("{r:?}");
        assert!(msg.contains(reason), "{msg}");
        assert!(!msg.contains("feed poller"), "{msg}");
        assert!(!msg.contains("orbit-mcp"), "{msg}");
        assert!(msg.contains("Exits still run"), "{msg}");
    }
}

#[test]
fn a_held_exit_only_says_why() {
    let inc = f(100);
    let r = evaluate_with_severity_reason(
        &mandate(),
        &facts(&inc, Some(100)),
        &zero_counters(),
        StalenessTier::None,
        Severity::Blacklist,
        Some(UNREADABLE_REASON),
        "OPEN",
    );
    let msg = format!("{r:?}");
    assert!(
        msg.contains("cannot read this safe's package records"),
        "{msg}"
    );
    assert!(!msg.contains("curator severity is"), "{msg}");
}
