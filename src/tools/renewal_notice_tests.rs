//! Without automatic-renewal consent, the owner notice is worded from the
//! plan's actual state, the same `plan.status` billing reports: an ended plan
//! is never told its next payment is due soon.
use super::renewal_watch::{self, NOTICE_ENDED, NOTICE_NO_CONSENT};
use crate::onboard::billing_record::{plan_block, plan_status};
use crate::onboard::paid_progress::{self as progress, Billing};
use serde_json::{Value, json};

const DAY: i64 = 86_400;
/// A fixed "now" for the tests.
const NOW: i64 = 1_793_039_617;

fn stamp(t: i64) -> String {
    chrono::DateTime::from_timestamp(t, 0)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn safe() -> alloy::primitives::Address {
    alloy::primitives::Address::repeat_byte(9)
}

/// The curator's answer for one pro layer in `state`, paid at `last` with a
/// two-day period and two days of grace.
fn curator_body(state: &str, last: i64) -> Value {
    json!({"safe": safe(), "indexed_as_of": stamp(NOW), "layers": [{
        "tier": "pro", "state": state, "entitled": state != "lapsed",
        "last_payment_at": stamp(last), "next_payment_due": stamp(last + 2 * DAY),
        "paid_until": stamp(last + 4 * DAY)}]})
}

/// One `get_billing_status` curator entry, built from the same decision
/// billing reports: its `plan` block and its `renewal` block.
fn entry(state: &str, last: i64) -> (Billing, Value) {
    let billing = progress::decide(&curator_body(state, last), safe(), false, None, NOW);
    let e = json!({"plan": plan_block(&billing), "renewal": billing.renewal_block()});
    (billing, e)
}

fn notice(e: &Value) -> Option<String> {
    renewal_watch::classify_without_consent(&json!({"curators": [e]})).3
}

#[test]
fn an_ended_plan_is_told_it_has_ended() {
    // Paid eight days ago: due and past its grace, so ended.
    let (billing, e) = entry("lapsed", NOW - 8 * DAY - 17_850);
    assert_eq!(plan_status(&billing), "ended");
    assert!(
        billing
            .status_line()
            .starts_with("Your paid plan has ended.")
    );
    let n = notice(&e).expect("an ended plan is worth telling");
    assert_eq!(n, NOTICE_ENDED);
    assert!(n.starts_with("Your paid plan has ended."), "{n}");
    assert!(!n.contains("due soon"), "{n}");
}

#[test]
fn a_plan_past_its_payment_date_says_when_it_was_due_and_nothing_later() {
    // Paid three days ago: due a day ago; the curator keeps it on a while.
    let last = NOW - 3 * DAY;
    let (billing, e) = entry("grace", last);
    assert_eq!(plan_status(&billing), "due");
    let n = notice(&e).expect("a plan past its payment date is worth telling");
    let (was, later) = (
        chrono::DateTime::from_timestamp(last + 2 * DAY, 0)
            .unwrap()
            .format("%-d %b %Y")
            .to_string(),
        chrono::DateTime::from_timestamp(last + 4 * DAY, 0)
            .unwrap()
            .format("%-d %b %Y")
            .to_string(),
    );
    assert_eq!(
        n,
        format!(
            "Your plan's payment was due on {was}. Automatic renewal isn't turned on, so this \
             renewal needs your approval. Your agent can show you the price."
        )
    );
    // The end of the period paid for is the only date; no later one, and
    // no word about how long access goes on.
    assert!(!n.contains(&later), "{n}");
    let lower = n.to_lowercase();
    for gone in ["stays on", "grace", "access continues"] {
        assert!(!lower.contains(gone), "{n}");
    }
    assert!(!n.contains("due soon") && !n.contains("ended"), "{n}");
}

#[test]
fn a_plan_due_soon_names_the_date() {
    // Paid 1.5 days ago: due in half a day, inside the one-day window.
    let last = NOW - 3 * DAY / 2;
    let (billing, e) = entry("current", last);
    assert_eq!(plan_status(&billing), "current");
    assert!(billing.due(), "the renewal window is open");
    let due = chrono::DateTime::from_timestamp(last + 2 * DAY, 0)
        .unwrap()
        .format("%-d %b %Y")
        .to_string();
    let n = notice(&e).expect("a renewal due soon is worth telling");
    assert!(
        n.starts_with(&format!("Your plan's next payment is due on {due}.")),
        "{n}"
    );
}

#[test]
fn a_current_plan_outside_its_window_has_no_notice() {
    let (billing, e) = entry("current", NOW - 3600);
    assert_eq!(plan_status(&billing), "current");
    assert!(!billing.due());
    assert_eq!(notice(&e), None);
    let c = renewal_watch::classify_without_consent(&json!({"curators": [e]}));
    assert_eq!(c.0, "not_due");
}

/// Several curators: the most pressing state is the one said.
#[test]
fn the_most_pressing_state_is_said() {
    let (_, soon) = entry("current", NOW - 3 * DAY / 2);
    let (_, ended) = entry("lapsed", NOW - 8 * DAY);
    let c = renewal_watch::classify_without_consent(&json!({"curators": [soon, ended]}));
    assert_eq!(c.3.as_deref(), Some(NOTICE_ENDED));
}

/// No plan state reported: the renewal block alone decides, in words that
/// claim no date.
#[test]
fn without_a_reported_state_the_notice_claims_no_timing() {
    let n = notice(&json!({"renewal": {"due": true}})).unwrap();
    assert_eq!(n, NOTICE_NO_CONSENT);
    assert!(!n.contains("soon") && !n.contains("ended"), "{n}");
}

/// Owner words in every state: no tool names, no field names.
#[test]
fn every_state_reads_in_owner_words() {
    let all = [
        entry("lapsed", NOW - 8 * DAY).1,
        entry("grace", NOW - 3 * DAY).1,
        entry("current", NOW - 3 * DAY / 2).1,
        json!({"renewal": {"due": true}}),
    ];
    for e in all {
        let n = notice(&e).unwrap();
        for word in ["renew_subscription", "mandate", "_", "co-owner", "grace"] {
            assert!(!n.contains(word), "{n}");
        }
    }
}
