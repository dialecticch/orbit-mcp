//! The plan a package needs, named in the refusal and the billing line.
use super::*;

/// The refusal names the plan and the call; the billing line never says "nothing to pay" while a
/// package needs a higher plan.
#[test]
fn a_needed_plan_is_named_with_the_call_that_gets_it() {
    let (msg, data) =
        plan_required_refusal("dialectic/hyperliquid-perps", "pro", "hyperevm-safe").unwrap();
    assert!(msg.contains("needs the pro plan"), "{msg}");
    assert!(
        msg.contains("present_subscription_quote with tier=pro"),
        "{msg}"
    );
    assert_eq!(data["code"], "plan_required");
    assert_eq!(data["next"]["args"]["tier"], "pro");
    assert!(plan_required_refusal("x", "free", "m").is_none());
    assert!(plan_required_refusal("x", "gold", "m").is_none());

    let needs = [("a", "basic"), ("b", "pro"), ("c", "pro"), ("d", "gold")];
    assert_eq!(
        plan_needed(needs, 0),
        Some(("pro".to_string(), vec!["b".to_string(), "c".to_string()]))
    );
    assert_eq!(plan_needed(needs, 2), None);
    assert_eq!(
        plan_needed([("a", "basic")], 0),
        Some(("basic".to_string(), vec!["a".to_string()]))
    );
    for granted in [false, true] {
        let line = plan_needed_line("pro", granted);
        assert!(!line.contains("nothing to pay"), "{line}");
        assert!(line.contains("pro plan"), "{line}");
    }
    assert_eq!(
        decide(
            &json!({"safe": Address::ZERO, "layers": []}),
            Address::ZERO,
            false,
            None,
            0
        )
        .nothing_to_pay(),
        Some(false)
    );
}

/// With no curator read at all, the line must not claim a tier the Safe was never asked about, only
/// that a package needs one.
#[test]
fn an_unread_plan_claims_no_tier_state() {
    let line = plan_needed_line_unread("pro");
    assert!(!line.to_lowercase().contains("free plan"), "{line}");
    assert!(
        !line.to_lowercase().contains("provided by the curator"),
        "{line}"
    );
    assert!(line.contains("pro plan"), "{line}");
}

/// A refused or unanswered read is unconfirmed, but only for the curator it names; a reported read,
/// a read for a different curator, or a Safe with no key on file for this curator at all, is not.
#[test]
fn a_refused_or_unanswered_read_is_unconfirmed_for_its_own_curator_only() {
    let mixed = json!({"curators": [
        {"curator": "dialectic", "read": "refused"},
        {"curator": "other", "read": "reported"},
    ]});
    assert!(billing_unconfirmed_for_curator(&mixed, "dialectic"));
    assert!(!billing_unconfirmed_for_curator(&mixed, "other"));
    assert!(!billing_unconfirmed_for_curator(&mixed, "unseen"));

    let unanswered = json!({"curators": [{"curator": "dialectic", "read": "unanswered"}]});
    assert!(billing_unconfirmed_for_curator(&unanswered, "dialectic"));

    let reported = json!({"curators": [{"curator": "dialectic", "read": "reported"}]});
    assert!(!billing_unconfirmed_for_curator(&reported, "dialectic"));

    // No key ever registered is a definite state, not an outage: it must not block a quote.
    let no_key = json!({"curators": [{"curator": "dialectic", "read": "no_key"}]});
    assert!(!billing_unconfirmed_for_curator(&no_key, "dialectic"));

    assert!(!billing_unconfirmed_for_curator(&json!({}), "dialectic"));
}

/// The owner sees `message` verbatim on the owner page, so it must be plain and name no tool; the
/// agent's step lives only in `data.next`.
#[test]
fn an_unconfirmed_billing_read_refuses_in_plain_words_with_the_step_in_next() {
    let (msg, data) = billing_unconfirmed_refusal("pro");
    assert!(msg.contains("pro plan"), "{msg}");
    assert!(msg.to_lowercase().contains("nothing was charged"), "{msg}");
    for tool in [
        "get_billing_status",
        "present_subscription_quote",
        "run_quick_setup",
    ] {
        assert!(!msg.contains(tool), "{msg}");
    }
    for jargon in ["staged", "billing read", "picture"] {
        assert!(!msg.to_lowercase().contains(jargon), "{msg}");
    }
    assert_eq!(data["code"], "billing_unconfirmed");
    let next = data["next"].as_str().expect("next is a string");
    assert!(next.contains("get_billing_status"), "{next}");
    assert!(next.to_lowercase().contains("not pay again"), "{next}");
}

/// Billing output that could not be parsed at all must not be treated as "fine" and let a quote
/// through.
#[test]
fn unreadable_billing_output_fails_closed() {
    assert!(billing_unconfirmed_or_unreadable(None, "dialectic"));
    let reported = json!({"curators": [{"curator": "dialectic", "read": "reported"}]});
    assert!(!billing_unconfirmed_or_unreadable(
        Some(&reported),
        "dialectic"
    ));
    let refused = json!({"curators": [{"curator": "dialectic", "read": "refused"}]});
    assert!(billing_unconfirmed_or_unreadable(
        Some(&refused),
        "dialectic"
    ));
}
