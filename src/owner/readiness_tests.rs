use serde_json::{Value, json};

use super::*;
use crate::onboard::linear::{RailStep, owner_line};
use crate::owner::protection_status;
use crate::tools::renewal_watch::{self, NOTICE_FUNDS, SafeDecision, WatchState};

const NOW: i64 = 1_765_812_000;

fn status(first_setup_complete: Value) -> Value {
    json!({
        "safe": "hyperevm-safe",
        "summary": owner_line(RailStep::Limits),
        "batch_prerequisites": {
            "machine": "hyperevm-safe",
            "chain": "hyperevm",
            "first_setup_complete": first_setup_complete,
        },
        "recovery_backup": { "required": false, "saved_by_user": false },
    })
}

fn done() -> Value {
    status(json!(true))
}

/// The protection status entry (1.2) for one setup-status verdict.
fn protection(verdict_status: &str, reason: Option<&str>) -> Value {
    protection_status::entry(
        "hyperevm-safe",
        &json!({
            "status": verdict_status,
            "reason": reason,
            "chain": "hyperevm",
            "safe_address": "0x00000000000000000000000000000000000000aa",
            "native_unit": "HYPE",
            "guardian": { "balance_base_units": "10", "floor_base_units": "5" },
        }),
        false,
        NOW,
    )
}

fn with_protection(p: Value) -> Facts {
    Facts {
        protection: Some(p),
        ..Facts::default()
    }
}

fn keys(r: &Value) -> Vec<&str> {
    r["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["key"].as_str().unwrap())
        .collect()
}

fn only<'a>(r: &'a Value, key: &str) -> &'a Value {
    let items = r["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{r}");
    assert_eq!(items[0]["key"], key, "{r}");
    &items[0]
}

#[test]
fn a_wallet_with_nothing_open_is_ready() {
    let r = build(&done(), &with_protection(protection("healthy", None)), NOW);
    assert_eq!(r["ready"], true);
    assert_eq!(r["items"], json!([]));
    assert_eq!(
        r["read"],
        json!({"status": "fresh", "observed_at": NOW, "reason": null})
    );
}

#[test]
fn protection_on_or_catching_up_is_no_item() {
    for verdict in ["healthy", "watchdog_unverified"] {
        let r = build(
            &done(),
            &with_protection(protection(verdict, Some("x"))),
            NOW,
        );
        assert_eq!(r["items"], json!([]), "{verdict}");
        assert_eq!(r["ready"], true, "{verdict}");
    }
}

#[test]
fn protection_off_comes_from_the_protection_status_with_its_sentence_and_action() {
    let reason = "Protection isn't set up on this computer.";
    let r = build(
        &done(),
        &with_protection(protection("needs_watchdog", Some(reason))),
        NOW,
    );
    let i = only(&r, "protection_off");
    assert_eq!(i["words"], reason);
    assert_eq!(i["action"], "turn_on");
    assert_eq!(i["chain"], "hyperevm");
    assert_eq!(i["blocks_trading"], false);
    assert_eq!(r["ready"], false);
    assert_eq!(r["read"]["status"], "fresh");
}

#[test]
fn a_stopped_watchdog_needs_a_restart_in_its_own_words() {
    let r = build(
        &done(),
        &with_protection(protection(
            "needs_watchdog",
            Some(crate::tools::WATCHDOG_STOPPED),
        )),
        NOW,
    );
    let i = only(&r, "protection_needs_restart");
    assert_eq!(i["words"].as_str(), Some(crate::tools::WATCHDOG_STOPPED));
    assert_eq!(i["action"], "restart");
    assert_eq!(r["ready"], false);
}

#[test]
fn protection_that_couldnt_be_checked_never_reads_as_not_ready() {
    let r = build(
        &done(),
        &with_protection(protection(
            "unknown",
            Some(crate::tools::PROTECTION_NOT_CHECKED),
        )),
        NOW,
    );
    let i = only(&r, "protection_unknown");
    assert_eq!(
        i["words"].as_str(),
        Some(crate::tools::PROTECTION_NOT_CHECKED)
    );
    assert_eq!(i["action"], "check_again");
    assert_eq!(r["ready"], Value::Null);
    assert_ne!(r["read"]["status"], "fresh");
    assert_eq!(
        r["read"]["reason"].as_str(),
        Some(crate::tools::PROTECTION_NOT_CHECKED)
    );
}

#[test]
fn a_stale_protection_answer_keeps_its_item_but_not_a_verdict() {
    let saved = protection("needs_watchdog", Some("off before"));
    let now_unknown = protection("unknown", Some(crate::tools::PROTECTION_NOT_CHECKED));
    let stale = protection_status::with_last_good(now_unknown, Some(&saved), NOW);
    let r = build(&done(), &with_protection(stale), NOW);
    assert_eq!(only(&r, "protection_off")["words"], "off before");
    assert_eq!(r["ready"], Value::Null);
    assert_eq!(r["read"]["status"], "stale");
}

#[test]
fn an_unfinished_setup_says_the_statuss_own_line_and_blocks_trading_only_without_a_root() {
    for unrooted in [true, false] {
        let facts = Facts {
            unrooted,
            ..Facts::default()
        };
        let r = build(&status(json!(false)), &facts, NOW);
        let i = only(&r, "setup_unfinished");
        assert_eq!(i["words"].as_str(), Some(owner_line(RailStep::Limits)));
        assert_eq!(i["action"], "open_setup");
        assert_eq!(i["blocks_trading"], unrooted);
        assert_eq!(r["ready"], false);
        assert_eq!(r["read"]["status"], "fresh");
    }
}

#[test]
fn an_unread_setup_is_not_not_ready() {
    let p = protection("unknown", Some(crate::tools::PROTECTION_NOT_CHECKED));
    let r = build(&status(Value::Null), &with_protection(p), NOW);
    assert_eq!(keys(&r), ["setup_unfinished", "protection_unknown"]);
    assert_eq!(r["ready"], Value::Null);
    assert_eq!(r["read"]["status"], "unread");
    assert_eq!(
        r["read"]["reason"].as_str(),
        Some(crate::tools::PROTECTION_NOT_CHECKED)
    );
}

#[test]
fn a_placeholder_safe_without_setup_facts_is_open_only_when_unrooted() {
    let body = json!({"safe": "hyperevm-safe"});
    let open = build(
        &body,
        &Facts {
            unrooted: true,
            ..Facts::default()
        },
        NOW,
    );
    assert_eq!(only(&open, "setup_unfinished")["blocks_trading"], true);
    assert_eq!(open["ready"], false);
    let unknown = build(&body, &Facts::default(), NOW);
    assert_eq!(unknown["ready"], Value::Null);
    assert_eq!(unknown["items"], json!([]));
}

#[test]
fn an_unchosen_market_list_is_its_own_item_without_words() {
    let mut body = status(json!(false));
    body["batch_prerequisites"]["perp_market_list"] = json!("needed");
    let r = build(&body, &Facts::default(), NOW);
    assert_eq!(keys(&r), ["setup_unfinished", "markets_not_chosen"]);
    let m = &r["items"][1];
    assert_eq!(m["words"], Value::Null);
    assert_eq!(m["action"], "choose_markets");
    for answered in ["answered", "skipped", "not_yet"] {
        body["batch_prerequisites"]["perp_market_list"] = json!(answered);
        assert_eq!(
            keys(&build(&body, &Facts::default(), NOW)),
            ["setup_unfinished"]
        );
    }
}

#[test]
fn an_unsaved_backup_after_setup_passes_the_status_sentence_through() {
    let mut body = done();
    body["recovery_backup"] =
        json!({"required": true, "saved_by_user": false, "tell_the_user": "Save it."});
    let r = build(&body, &Facts::default(), NOW);
    let i = only(&r, "backup_unsaved");
    assert_eq!(i["words"], body["recovery_backup"]["tell_the_user"]);
    assert_eq!(i["action"], Value::Null);
    assert_eq!(r["ready"], false);
}

#[test]
fn a_waiting_permission_update_is_an_item() {
    let mut body = done();
    body["batch_prerequisites"]["root_update"] = json!({"state": "waiting", "tx_builder_json": {}});
    let r = build(&body, &Facts::default(), NOW);
    assert_eq!(only(&r, "permissions_update_waiting")["words"], Value::Null);
    body["batch_prerequisites"]["root_update"] = json!({"state": "executed"});
    assert_eq!(build(&body, &Facts::default(), NOW)["ready"], true);
}

#[test]
fn a_due_renewal_says_the_renewal_checks_own_notice() {
    let dir = tempfile::tempdir().unwrap();
    let decision = |status: &str| SafeDecision {
        decision: "blocked".into(),
        status: status.into(),
        reason: String::new(),
        at_unix: NOW,
        owner_notice: Some(NOTICE_FUNDS.into()),
        notified: false,
        curator: None,
        tier: None,
    };
    let mut watch = WatchState::default();
    watch
        .safes
        .insert("hyperevm-safe".into(), decision("funds_short"));
    watch
        .safes
        .insert("base-safe".into(), decision("no_consent"));
    renewal_watch::save_for_test(dir.path(), &watch);

    let notice = plan_notice(dir.path(), "hyperevm-safe", true);
    assert_eq!(notice.as_deref(), Some(NOTICE_FUNDS));
    // A "renewal isn't turned on" decision drops once the signed renewal is on, as in Needs you.
    assert_eq!(plan_notice(dir.path(), "base-safe", true), None);
    assert!(plan_notice(dir.path(), "base-safe", false).is_some());
    assert_eq!(plan_notice(dir.path(), "other-safe", false), None);

    let facts = Facts {
        plan_notice: notice,
        ..Facts::default()
    };
    let r = build(&done(), &facts, NOW);
    let i = only(&r, "plan_unpaid");
    assert_eq!(i["words"].as_str(), Some(NOTICE_FUNDS));
    assert_eq!(i["action"], "pay_plan");
    assert_eq!(i["blocks_trading"], false);
    assert_eq!(r["ready"], false);
}

#[test]
fn connections_waiting_for_the_owner_use_the_needs_you_line() {
    let facts = Facts {
        connections_waiting: true,
        ..Facts::default()
    };
    let r = build(&done(), &facts, NOW);
    let i = only(&r, "connections_unapproved");
    assert_eq!(
        i["words"].as_str(),
        Some(crate::owner::needs_sources::CONNECTIONS_WAITING)
    );
    assert_eq!(i["action"], "open_connections");
    assert_eq!(r["ready"], false);
}

#[test]
fn a_network_that_didnt_answer_is_a_failed_read_not_a_verdict() {
    let mut body = done();
    body["rpc_reachable"] = json!({"chain": "hyperevm", "reachable": false});
    let r = build(&body, &Facts::default(), NOW);
    let i = only(&r, CONNECTION_UNREAD);
    assert_eq!(i["words"], Value::Null);
    assert_eq!(i["action"], "open_connections");
    assert_eq!(r["ready"], Value::Null);
    assert_eq!(r["read"]["status"], "unread");
    body["rpc_reachable"]["reachable"] = json!(true);
    assert_eq!(build(&body, &Facts::default(), NOW)["ready"], true);
}

#[test]
fn every_key_and_action_is_from_the_fixed_lists() {
    let mut body = status(json!(false));
    body["batch_prerequisites"]["perp_market_list"] = json!("needed");
    body["rpc_reachable"] = json!({"chain": "hyperevm", "reachable": false});
    let facts = Facts {
        protection: Some(protection("needs_funding", Some("x"))),
        unrooted: true,
        plan_notice: Some(NOTICE_FUNDS.into()),
        connections_waiting: true,
    };
    let r = build(&body, &facts, NOW);
    assert_eq!(r["items"].as_array().unwrap().len(), 6);
    for i in r["items"].as_array().unwrap() {
        let key = i["key"].as_str().unwrap();
        assert!(KEYS.contains(&key) || key == CONNECTION_UNREAD, "{key}");
        if let Some(a) = i["action"].as_str() {
            assert!(ACTIONS.contains(&a), "{a}");
        }
    }
    // A fresh open item makes it "not ready" even beside a failed read.
    assert_eq!(r["ready"], false);
}

#[test]
fn a_status_that_couldnt_be_read_gives_ready_null_and_the_last_good_items() {
    let none = not_read(None);
    assert_eq!(none["ready"], Value::Null);
    assert_eq!(none["items"], json!([]));
    assert_eq!(none["read"]["status"], "unread");

    let saved = build(&status(json!(false)), &Facts::default(), NOW - 60);
    let stale = not_read(Some(&saved));
    assert_eq!(stale["ready"], Value::Null);
    assert_eq!(stale["items"], saved["items"]);
    assert_eq!(stale["read"]["status"], "stale");
    assert_eq!(stale["read"]["observed_at"], NOW - 60);
}

#[test]
fn only_fresh_readiness_is_saved_and_the_agent_state_reads_it() {
    let dir = tempfile::tempdir().unwrap();
    let ready = build(&done(), &Facts::default(), NOW);
    let open = build(&status(json!(false)), &Facts::default(), NOW);
    let unread = not_read(None);
    save(
        dir.path(),
        &[
            ("a".into(), ready.clone()),
            ("b".into(), open),
            ("c".into(), unread),
        ],
    )
    .unwrap();
    let saved = load_saved(dir.path());
    assert_eq!(saved.keys().collect::<Vec<_>>(), ["a", "b"]);

    let all = |ms: &[&str], now| {
        overall(
            &saved,
            &ms.iter().map(|m| m.to_string()).collect::<Vec<_>>(),
            now,
        )
    };
    assert_eq!(all(&["a"], NOW)["ready"], true);
    assert_eq!(all(&["a"], NOW)["read"]["status"], "fresh");
    assert_eq!(all(&["a", "b"], NOW)["ready"], false);
    // A wallet with nothing saved is unknown, never "ready".
    assert_eq!(all(&["a", "c"], NOW)["ready"], Value::Null);
    assert_ne!(all(&["a", "c"], NOW)["read"]["status"], "fresh");
    assert_eq!(all(&[], NOW)["ready"], Value::Null);
    assert_eq!(all(&[], NOW)["read"]["status"], "unread");
    // An old saved answer says so.
    assert_eq!(
        all(&["a"], NOW + SAVED_FRESH_S + 1)["read"]["status"],
        "stale"
    );
}
