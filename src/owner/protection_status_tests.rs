use serde_json::{Value, json};

use super::*;

const NOW: i64 = 1_765_812_000;

fn verdict(status: &str, reason: &str, balance: &str, floor: &str) -> Value {
    json!({
        "status": status,
        "reason": reason,
        "chain": "hyperevm",
        "safe_address": "0x00000000000000000000000000000000000000aa",
        "native_unit": "HYPE",
        "guardian": { "balance_base_units": balance, "floor_base_units": floor },
    })
}

fn one(status: &str, reason: &str) -> Value {
    entry(
        "hyperevm-safe",
        &verdict(status, reason, "10", "5"),
        false,
        NOW,
    )
}

#[test]
fn every_verdict_maps_to_one_state_and_one_action() {
    let cases = [
        ("healthy", "", "on", Value::Null),
        ("watchdog_unverified", "x", "catching_up", Value::Null),
        ("needs_funding", "x", "off", json!("turn_on")),
        ("needs_watchdog", "x", "off", json!("turn_on")),
        (
            "needs_watchdog",
            crate::tools::WATCHDOG_STOPPED,
            "needs_restart",
            json!("restart"),
        ),
        ("watchdog_stuck", "x", "needs_restart", json!("restart")),
        ("unsupported_host", "x", "off", Value::Null),
        ("unknown", "x", "unknown", json!("check_again")),
        ("something_new", "x", "unknown", json!("check_again")),
    ];
    for (status, reason, state, action) in cases {
        let e = one(status, reason);
        assert_eq!(e["state"], state, "{status}");
        assert_eq!(e["action"], action, "{status}");
        assert!(STATES.contains(&e["state"].as_str().unwrap()));
        if let Some(a) = e["action"].as_str() {
            assert!(ACTIONS.contains(&a), "{a}");
        }
    }
}

#[test]
fn the_wallet_name_and_the_full_address_both_come_back() {
    let e = one("healthy", "");
    assert_eq!(e["safe"], "hyperevm-safe");
    assert_eq!(e["address"], "0x00000000000000000000000000000000000000aa");
    assert_eq!(e["chain"], "hyperevm");
}

#[test]
fn on_says_no_reason_and_a_fresh_read() {
    let e = one("healthy", "Guardian native gas and watchdog cycle verified");
    assert!(e["reason"].is_null());
    assert_eq!(e["read"]["status"], "fresh");
    assert_eq!(e["read"]["observed_at"], NOW);
    assert!(e["needs_fees"].is_null());
}

#[test]
fn a_pending_restart_turns_on_into_needs_restart() {
    let e = entry("s", &verdict("healthy", "", "10", "5"), true, NOW);
    assert_eq!(e["state"], "needs_restart");
    assert_eq!(e["action"], "restart");
}

#[test]
fn healthy_below_its_reserve_stays_on_and_offers_a_top_up() {
    let e = entry("s", &verdict("healthy", "", "3", "5"), false, NOW);
    assert_eq!(e["state"], "on");
    assert_eq!(e["action"], "add_fees");
    assert_eq!(e["needs_fees"]["base_units"], "2");
    assert_eq!(e["needs_fees"]["symbol"], "HYPE");
}

#[test]
fn fees_are_the_shortfall_in_whole_units_never_zero() {
    let e = entry(
        "s",
        &verdict("needs_funding", "x", "800000000000000", "5000000000000000"),
        false,
        NOW,
    );
    assert_eq!(e["needs_fees"]["amount"], "0.0042");
    assert_eq!(e["needs_fees"]["base_units"], "4200000000000000");
    let enough = entry("s", &verdict("needs_funding", "x", "5", "5"), false, NOW);
    assert!(enough["needs_fees"].is_null());
    let unread = entry("s", &verdict("needs_funding", "x", "", "5"), false, NOW);
    assert!(unread["needs_fees"].is_null());
}

#[test]
fn an_unknown_state_is_never_fresh_and_shows_no_amount() {
    let e = entry("s", &verdict("unknown", "couldn't", "1", "5"), false, NOW);
    assert_eq!(e["read"]["status"], "unread");
    assert!(e["read"]["observed_at"].is_null());
    assert!(e["needs_fees"].is_null());
}

#[test]
fn a_failed_read_keeps_the_last_good_answer_marked_stale() {
    let saved = one("healthy", "");
    let failed = one("unknown", "Orbit couldn't check protection just now.");
    let out = with_last_good(failed, Some(&saved), NOW);
    assert_eq!(out["state"], "on");
    assert_eq!(out["read"]["status"], "stale");
    assert_eq!(out["read"]["observed_at"], NOW);
    assert_eq!(
        out["read"]["reason"],
        "Orbit couldn't check protection just now."
    );
    assert_eq!(out["action"], "check_again");
}

#[test]
fn without_a_last_good_answer_a_failed_read_stays_unknown() {
    let failed = one("unknown", "x");
    assert_eq!(with_last_good(failed.clone(), None, NOW), failed);
    let saved_unknown = one("unknown", "y");
    assert_eq!(
        with_last_good(failed.clone(), Some(&saved_unknown), NOW),
        failed
    );
}

#[test]
fn a_saved_answer_from_the_future_or_over_a_day_old_is_not_used() {
    let saved = one("healthy", "");
    let failed = one("unknown", "x");
    // Read after the saved reading's day is over.
    let late = NOW + LAST_GOOD_MAX_AGE_SECS + 1;
    assert_eq!(with_last_good(failed.clone(), Some(&saved), late), failed);
    // Read "before" the saved reading (clock moved back).
    assert_eq!(
        with_last_good(failed.clone(), Some(&saved), NOW - 1),
        failed
    );
    // Within the day it still stands in.
    let within = NOW + LAST_GOOD_MAX_AGE_SECS;
    assert_eq!(with_last_good(failed, Some(&saved), within)["state"], "on");
}

#[test]
fn a_saved_answer_of_another_safe_or_network_under_the_same_name_is_not_used() {
    let failed = one("unknown", "x");
    let mut elsewhere = one("healthy", "");
    elsewhere["address"] = json!("0x00000000000000000000000000000000000000bb");
    assert_eq!(
        with_last_good(failed.clone(), Some(&elsewhere), NOW),
        failed
    );
    let mut other_chain = one("healthy", "");
    other_chain["chain"] = json!("base");
    assert_eq!(
        with_last_good(failed.clone(), Some(&other_chain), NOW),
        failed
    );
}

#[test]
fn a_fresh_answer_replaces_the_saved_one() {
    let saved = one("healthy", "");
    let fresh = one("needs_funding", "x");
    assert_eq!(with_last_good(fresh.clone(), Some(&saved), NOW), fresh);
}

#[test]
fn only_fresh_entries_are_saved_and_they_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let good = one("healthy", "");
    let bad = entry("other-safe", &verdict("unknown", "x", "", ""), false, NOW);
    save(dir.path(), &[good.clone(), bad]).unwrap();
    let loaded = load_saved(dir.path());
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded.get("hyperevm-safe"), Some(&good));
    // Nothing temporary is left beside the file.
    let names: Vec<_> = std::fs::read_dir(dir.path().join("owner"))
        .unwrap()
        .collect();
    assert_eq!(names.len(), 1);
}

#[test]
fn an_unreadable_saved_file_counts_as_none() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("owner")).unwrap();
    std::fs::write(dir.path().join("owner/protection-last.json"), b"{not json").unwrap();
    assert!(load_saved(dir.path()).is_empty());
}
