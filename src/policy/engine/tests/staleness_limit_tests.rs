//! A staleness refusal states how old the data is and how old it may be
//! (`l1_after_s` / `l2_after_s`), in plain words. The shared `mandate()` uses the
//! defaults: L1 1 hour, L2 6 hours.

use super::*;

fn explanation(tier: StalenessTier, age: Option<u64>, refused: Option<&str>) -> String {
    let action = f(100);
    let mut fx = facts(&action, Some(100));
    fx.feed_age_s = age;
    let r = evaluate_with_reasons(
        &mandate(),
        &fx,
        &zero_counters(),
        tier,
        Severity::Normal,
        None,
        false,
        refused,
        "OPEN",
    );
    let Verdict::Deny { explanation, .. } = r.verdict else {
        panic!("expected a deny, got {:?}", r.verdict)
    };
    explanation
}

#[test]
fn l1_states_the_age_and_the_l1_limit() {
    assert_eq!(
        explanation(StalenessTier::L1, Some(5_400), None),
        "market data is stale (L1): no position increases; rebalance/exit remains allowed. \
         It is 90 minutes old, and the limit is 1 hour."
    );
}

#[test]
fn l2_states_the_age_and_the_l2_limit() {
    assert_eq!(
        explanation(StalenessTier::L2, Some(30_000), None),
        "market data is stale (L2): no position increases (exits still run). \
         It is 8 hours 20 minutes old, and the limit is 6 hours."
    );
}

#[test]
fn l2_with_no_data_yet_says_so_and_still_states_the_limit() {
    assert_eq!(
        explanation(StalenessTier::L2, None, None),
        "market data is stale (L2): no position increases (exits still run). \
         No market data has arrived yet, and the limit is 6 hours."
    );
}

#[test]
fn a_refused_feed_keeps_its_cause_and_adds_the_age() {
    let l1 = explanation(
        StalenessTier::L1,
        Some(4_000),
        Some("the feed refused access (HTTP 402)"),
    );
    assert_eq!(
        l1,
        "market data is stale (L1) because the feed refused access (HTTP 402). \
         It is 66 minutes old, and the limit is 1 hour."
    );
    let l2 = explanation(
        StalenessTier::L2,
        Some(21_600),
        Some("the feed refused access (HTTP 402)"),
    );
    assert_eq!(
        l2,
        "market data is stale (L2) because the feed refused access (HTTP 402): no position \
         increases (exits still run). It is 6 hours old, and the limit is 6 hours."
    );
}

#[test]
fn age_words_are_plain() {
    assert_eq!(age_words(1), "1 second");
    assert_eq!(age_words(45), "45 seconds");
    assert_eq!(age_words(119), "119 seconds");
    assert_eq!(age_words(120), "2 minutes");
    assert_eq!(age_words(600), "10 minutes");
    assert_eq!(age_words(3_600), "1 hour");
    assert_eq!(age_words(5_400), "90 minutes");
    assert_eq!(age_words(7_200), "2 hours");
    assert_eq!(age_words(7_260), "2 hours 1 minute");
}

#[test]
fn an_age_that_rounds_to_the_limit_falls_back_to_seconds() {
    // 3_630 s would read "60 minutes old, and the limit is 1 hour" — the same
    // number twice. Seconds keep the two apart.
    assert_eq!(
        age_and_limit(Some(3_630), 3_600),
        "It is 3630 seconds old, and the limit is 3600 seconds."
    );
    assert_eq!(
        age_and_limit(Some(625), 600),
        "It is 625 seconds old, and the limit is 600 seconds."
    );
}
