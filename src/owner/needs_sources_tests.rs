//! The rest of Needs you.

use super::*;

fn plain(s: &str) -> bool {
    !s.contains('_')
        && !s.contains("0x")
        && !["guardian", "module", "rpc", "checkpoint", "block"]
            .iter()
            .any(|w| s.to_ascii_lowercase().contains(w))
}

#[test]
fn a_renewal_notice_is_said_once_for_the_plan() {
    let d: std::collections::BTreeMap<String, (Option<String>, i64)> = [
        (
            "base-safe".to_string(),
            (
                Some("Your plan's next renewal needs your approval this once.".to_string()),
                10,
            ),
        ),
        (
            "other".to_string(),
            (
                Some("Your plan's next renewal needs your approval this once.".to_string()),
                20,
            ),
        ),
        ("quiet".to_string(), (None, 30)),
    ]
    .into_iter()
    .collect();
    let items = renewal(&d);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].title, "Your plan needs you");
    assert_eq!(items[0].open, Some("billing"));
    assert!(renewal(&Default::default()).is_empty());
}

#[test]
fn renewal_reads_the_saved_decision_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    assert!(
        renewal_from_state(dir.path()).is_empty(),
        "no file: nothing needs you"
    );
}

#[test]
fn stuck_history_and_wallets_are_plain_and_open_the_right_page() {
    let s = stuck("hyperevm-safe", "hyperevm", 5);
    assert_eq!(
        s.title,
        "Orbit’s record of past activity on HyperEVM is behind"
    );
    assert_eq!(
        (s.open, s.open_safe.as_deref()),
        (Some("connections"), Some("hyperevm-safe"))
    );
    let changed = wallets("base-safe", "base", true, 1);
    let fresh = wallets("base-safe", "base", false, 1);
    assert_eq!(
        changed.title,
        "Confirm the approval keys that control your wallet on Base"
    );
    assert!(
        changed
            .detail
            .as_deref()
            .unwrap()
            .starts_with("They changed")
    );
    assert!(
        fresh
            .detail
            .as_deref()
            .unwrap()
            .starts_with("Orbit hasn’t recorded them yet")
    );
    assert_eq!(changed.open, Some("wallets"));
    for item in [s, changed, fresh] {
        assert!(
            plain(&item.title) && plain(item.detail.as_deref().unwrap()),
            "{item:?}"
        );
        assert_eq!(item.kind, "notice");
    }
}

#[test]
fn the_actions_meter_shape() {
    assert_eq!(
        super::super::agent_state::meter(4, 12),
        json!({"used": 4, "limit": 12})
    );
}

#[test]
fn wallet_checks_are_reused_for_five_minutes_for_the_same_safes() {
    assert_eq!(WALLET_CHECK_TTL_S, 300);
    assert!(cache_fresh(1_000, 1_000, "a", "a"));
    assert!(cache_fresh(1_000, 1_299, "a", "a"));
    assert!(
        !cache_fresh(1_000, 1_300, "a", "a"),
        "five minutes on: read again"
    );
    assert!(
        !cache_fresh(1_000, 1_010, "a", "b"),
        "different Safes: read again"
    );
    assert!(
        !cache_fresh(1_000, 900, "a", "a"),
        "a clock that went back: read again"
    );
}

#[test]
fn the_limits_are_the_mandate_values_in_plain_fields() {
    let m: crate::policy::mandate::Mandate = toml::from_str(
        "[mandate]\nversion = 1\nmachine = \"m\"\n\n[caps]\nper_tx = \"100\"\ndaily_deployment = \"250\"\n\n[cadence]\nmax_actions_per_hour = 2\nmax_actions_per_day = 12\n\n[review]\nmode = \"veto_window\"\nabove_per_tx = \"400\"\nabove_daily = \"800\"\n\n[scope]\n",
    )
    .unwrap();
    let v = super::super::agent_state::limits_of(&m);
    assert_eq!(v["per_action"], "100");
    assert_eq!(v["per_day"], "250");
    assert_eq!(v["ask_above"], "400");
    assert_eq!(v["actions_per_day"], 12);
}

/// Money at an earlier address is said plainly, with the wallets
/// it belongs to, and never implies anyone else owns it.
#[test]
fn an_earlier_address_with_money_is_said_plainly() {
    let entry = crate::onboard::predicted_safe::ShownAddress {
        chain: "base".into(),
        address: alloy::primitives::Address::repeat_byte(0x41),
        owners: vec![alloy::primitives::Address::repeat_byte(0xab)],
        threshold: 1,
        operator: alloy::primitives::Address::repeat_byte(9),
        first_shown_unix: 1,
    };
    let item = super::earlier_address(&entry, 5);
    assert_eq!(item.title, "Money arrived at an earlier address");
    let detail = item.detail.unwrap();
    assert!(
        detail.starts_with("It's controlled by the approval keys you set then (0xabab…abab)."),
        "{detail}"
    );
    assert!(!detail.to_lowercase().contains("co-owner"));
}

/// Needs you reads renewal the same way as Billing's toggle. A saved "isn't
/// turned on" decision is dropped once the signed renewal is on for that
/// Safe; other renewal notices stay.
#[test]
fn renewal_on_drops_a_stale_no_consent_notice() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = crate::tools::renewal_watch::WatchState::default();
    crate::tools::renewal_watch::record(
        &mut state,
        "base-safe",
        (
            "blocked",
            "no_consent".into(),
            "renewal is due".into(),
            Some("Automatic renewal isn't turned on, so this renewal needs your approval.".into()),
        ),
        10,
    );
    crate::tools::renewal_watch::record(
        &mut state,
        "other",
        (
            "blocked",
            "funds_short".into(),
            "short".into(),
            Some("Add funds so it can renew.".into()),
        ),
        11,
    );
    crate::tools::renewal_watch::save_for_test(dir.path(), &state);
    let all = renewal_from_state_with(dir.path(), |_| false);
    assert_eq!(all.len(), 2);
    let on = renewal_from_state_with(dir.path(), |safe| safe == "base-safe");
    assert_eq!(
        on.len(),
        1,
        "{:?}",
        on.iter().map(|n| &n.detail).collect::<Vec<_>>()
    );
    assert_eq!(on[0].detail.as_deref(), Some("Add funds so it can renew."));
    // The cause travels with the item, for Billing's own check.
    assert!(all.iter().any(|n| n.technical["cause"] == "no_consent"));
}

fn wallet(ready: serde_json::Value, items: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"safe": "main", "address": "a", "chain": "base",
        "readiness": {"ready": ready, "items": items}})
}

fn ready_item(key: &str, words: Option<&str>, action: &str, blocks: bool) -> serde_json::Value {
    serde_json::json!({"key": key, "chain": "base", "words": words, "action": action,
        "blocks_trading": blocks})
}

#[test]
fn readiness_line_only_for_a_wallet_read_as_not_ready() {
    let items = serde_json::json!([ready_item(
        "protection_off",
        Some("Protection is off."),
        "turn_on",
        true
    )]);
    for ready in [serde_json::Value::Null, serde_json::json!(true)] {
        assert!(readiness(&[wallet(ready, items.clone())], 5).is_none());
    }
    assert!(readiness(&[serde_json::json!({"safe": "main", "readiness": null})], 5).is_none());
    let n = readiness(&[wallet(serde_json::json!(false), items)], 5).unwrap();
    assert_eq!(n.id, "readiness");
    assert_eq!(n.kind, "notice");
    assert_eq!(n.title, "Protection is off.");
    assert!(n.detail.is_none());
    assert_eq!(n.network.as_deref(), Some("base"));
    assert_eq!(n.open, Some("protection"));
    assert_eq!(n.open_safe.as_deref(), Some("main"));
    assert_eq!(n.since, 5);
}

#[test]
fn readiness_line_skips_items_shown_elsewhere_or_without_words() {
    let items = serde_json::json!([
        ready_item(
            "connections_unapproved",
            Some("Approve them."),
            "open_connections",
            true
        ),
        ready_item("plan_unpaid", Some("Renew the plan."), "pay_plan", true),
        ready_item("markets_not_chosen", None, "choose_markets", true),
    ]);
    assert!(readiness(&[wallet(serde_json::json!(false), items)], 0).is_none());
}

#[test]
fn readiness_line_prefers_what_blocks_trading() {
    let items = serde_json::json!([
        ready_item(
            "backup_unsaved",
            Some("Save your backup."),
            "open_setup",
            false
        ),
        ready_item(
            "protection_needs_restart",
            Some("Restart protection."),
            "restart",
            true
        ),
    ]);
    let n = readiness(&[wallet(serde_json::json!(false), items)], 0).unwrap();
    assert_eq!(n.title, "Restart protection.");
    let only_backup = serde_json::json!([ready_item(
        "backup_unsaved",
        Some("Save your backup."),
        "open_setup",
        false
    )]);
    let n = readiness(&[wallet(serde_json::json!(false), only_backup)], 0).unwrap();
    assert_eq!(n.open, Some("wallets"));
}

#[test]
fn readiness_actions_open_the_right_place() {
    assert_eq!(readiness_open(Some("pay_plan")), Some("billing"));
    assert_eq!(
        readiness_open(Some("open_connections")),
        Some("connections")
    );
    for a in ["turn_on", "restart", "check_again", "add_fees"] {
        assert_eq!(readiness_open(Some(a)), Some("protection"));
    }
    assert_eq!(readiness_open(Some("open_setup")), Some("wallets"));
    assert_eq!(readiness_open(Some("choose_markets")), None);
    assert_eq!(readiness_open(None), None);
}

// ── Orbit's Hyperliquid key stopped with no open alert ─────────────────────

fn hl_wallets(
    safe: alloy::primitives::Address,
) -> Vec<(String, alloy::primitives::Address, String)> {
    vec![("hyperevm-safe".to_string(), safe, "hyperevm".to_string())]
}

/// A stop Orbit or the owner engaged with no alert open: one notice that opens the wallet's
/// Hyperliquid settings, in plain words, with no resume of its own.
#[test]
fn a_stopped_key_with_no_alert_is_one_notice_opening_hyperliquid_settings() {
    let dir = tempfile::tempdir().unwrap();
    let safe = alloy::primitives::Address::repeat_byte(4);
    crate::hl_agent::LocalStop::for_safe(dir.path(), safe)
        .engage()
        .unwrap();
    let items = hl_key_stopped(dir.path(), &hl_wallets(safe));
    assert_eq!(items.len(), 1, "{items:?}");
    let it = &items[0];
    assert_eq!(it.id, format!("{HL_STOPPED_PREFIX}{safe:#x}"));
    assert_eq!(it.kind, "notice");
    assert_eq!(it.title, HL_KEY_STOPPED_TITLE);
    assert_eq!(
        it.detail.as_deref(),
        Some(crate::hl_agent::SIGNER_STOPPED_DETAIL)
    );
    assert_eq!(it.open, Some("hyperliquid"));
    assert_eq!(it.open_safe.as_deref(), Some("hyperevm-safe"));
    assert_eq!(it.network.as_deref(), Some("hyperevm"));
    assert!(it.since > 0);
    assert_eq!(it.technical["stop"], "stopped");
    assert!(plain(&it.title) && plain(it.detail.as_deref().unwrap()));
    // The title is said once: the detail starts after the summary's first sentence.
    assert_eq!(
        crate::hl_agent::SIGNER_STOPPED_SUMMARY,
        format!("{}. {}", it.title, it.detail.as_deref().unwrap())
    );
    assert!(it.proposal_id.is_none() && it.batch.is_none() && it.reset_safe.is_none());
}

/// A stop from an executed removal of Orbit's key says to register it again.
#[test]
fn a_stop_after_the_key_was_removed_says_to_register_it_again() {
    let dir = tempfile::tempdir().unwrap();
    let safe = alloy::primitives::Address::repeat_byte(5);
    crate::hl_agent::LocalStop::for_safe(dir.path(), safe)
        .engage_for_removal(7)
        .unwrap();
    let items = hl_key_stopped(dir.path(), &hl_wallets(safe));
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(
        items[0].detail.as_deref(),
        Some(
            format!(
                "{} {HL_KEY_REMOVED_LINE}",
                crate::hl_agent::SIGNER_STOPPED_DETAIL
            )
            .as_str()
        )
    );
    assert_eq!(items[0].technical["stop"], "removal");
}

/// An open alert about orders Orbit didn't send already says the key is stopped: no second
/// item. A "noticed" notice (the owner also trades) does not stand in for it.
#[test]
fn an_open_orders_alert_is_the_only_item_for_its_stop() {
    let dir = tempfile::tempdir().unwrap();
    let safe = alloy::primitives::Address::repeat_byte(6);
    crate::hl_agent::LocalStop::for_safe(dir.path(), safe)
        .engage()
        .unwrap();
    let row = crate::hl_monitor::Foreign {
        kind: "fill".into(),
        coin: "ETH".into(),
        oid: Some(1),
        tid: Some(1),
        side: None,
        size: None,
        price: None,
        time_ms: 1,
    };
    let noticed_only = crate::hl_monitor::Watch {
        machine: "hyperevm-safe".into(),
        noticed: vec![row.clone()],
        ..Default::default()
    };
    crate::hl_monitor::save(dir.path(), safe, &noticed_only).unwrap();
    assert_eq!(hl_key_stopped(dir.path(), &hl_wallets(safe)).len(), 1);
    let alert = crate::hl_monitor::Watch {
        machine: "hyperevm-safe".into(),
        foreign: vec![row],
        stopped_by_alert: true,
        ..Default::default()
    };
    crate::hl_monitor::save(dir.path(), safe, &alert).unwrap();
    assert!(hl_key_stopped(dir.path(), &hl_wallets(safe)).is_empty());
}

/// No stop, no item.
#[test]
fn a_key_in_use_raises_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let safe = alloy::primitives::Address::repeat_byte(7);
    assert!(hl_key_stopped(dir.path(), &hl_wallets(safe)).is_empty());
}

/// A stop-loss item says its title once: the text gives only the reason, as a full sentence, and
/// says "wallet", as the page does. The page shows the title with the text everywhere it shows the
/// item (the Needs you card and list); the activity feed takes only items with a review.
#[test]
fn a_stop_loss_item_says_its_title_once() {
    use super::{PERP_STOP_NEED_TITLE, perp_stop_need_text};
    let cases = [
        (
            "stale",
            "no_position",
            "The position was already closed or had turned the other way.",
        ),
        (
            "refused",
            "profit_side",
            "After the fill, its price was on the profit side of your average entry price.",
        ),
        (
            "refused",
            "no_usable_price",
            "Orbit couldn't work out a price Hyperliquid accepts.",
        ),
        (
            "refused",
            "preview_mismatch",
            "Orbit's record of that order doesn't match what was confirmed.",
        ),
        (
            "waiting",
            "stopped",
            "Orbit has stopped using its Hyperliquid key for this wallet.",
        ),
    ];
    for (state, reason, text) in cases {
        let got = perp_stop_need_text(state, reason).unwrap();
        assert_eq!(got, text);
        assert!(!got.contains("stop-loss given with a perp order"), "{got}");
        assert!(!got.contains("Safe"), "{got}");
    }
    assert_eq!(
        PERP_STOP_NEED_TITLE,
        "A stop-loss given with a perp order isn't in place"
    );
    for (state, reason) in [
        ("in_review", "in_review"),
        ("waiting", "entry_open"),
        ("guarding", ""),
    ] {
        assert_eq!(perp_stop_need_text(state, reason), None, "{state}");
    }
}

#[cfg(feature = "write")]
mod key_gone {
    use super::super::{HL_KEY_GONE_PREFIX, HL_STOPPED_PREFIX, hl_key_gone};
    use super::hl_wallets;
    use crate::hl_key_life::{
        GONE_READ_GAP_MS, KeyLife, gone_life, gone_note, load_gone, note_read, record_read,
    };
    use alloy::primitives::Address;

    const T0: u64 = 1_800_000_000_000;

    fn safe() -> Address {
        Address::repeat_byte(0x51)
    }
    fn key() -> Address {
        Address::repeat_byte(0x4b)
    }
    fn read(dir: &std::path::Path, life: KeyLife, quiet: bool, at: u64) {
        record_read(dir, safe(), Some((key(), life)), quiet, at).unwrap();
    }

    /// Shown after the second read a minute after the first, never after one, nor after two in
    /// the same minute; in the owner notice's own words, opening the wallet's Hyperliquid settings.
    #[test]
    fn a_gone_key_shows_after_the_second_read_a_minute_apart() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        read(d, KeyLife::NoLongerListed, false, T0);
        assert!(hl_key_gone(d, &hl_wallets(safe())).is_empty(), "one read");
        read(d, KeyLife::NoLongerListed, false, T0 + GONE_READ_GAP_MS - 1);
        assert!(
            hl_key_gone(d, &hl_wallets(safe())).is_empty(),
            "same minute"
        );
        assert_eq!(gone_note(d, "hyperevm-safe", safe()), None);
        read(d, KeyLife::NoLongerListed, false, T0 + GONE_READ_GAP_MS);
        let items = hl_key_gone(d, &hl_wallets(safe()));
        assert_eq!(items.len(), 1);
        let notice = KeyLife::NoLongerListed.owner_notice().unwrap();
        assert_eq!(items[0].id, format!("{HL_KEY_GONE_PREFIX}{:#x}", safe()));
        assert_eq!(Some(items[0].title.clone()), notice.title);
        assert_eq!(items[0].detail.as_deref(), Some(notice.text.as_str()));
        assert_eq!(items[0].open, Some("hyperliquid"));
        assert_eq!(items[0].since, i64::try_from(T0 / 1000).unwrap());
        // The agent's prepare note is the status tool's own line.
        assert_eq!(
            gone_note(d, "hyperevm-safe", safe()),
            KeyLife::NoLongerListed.agent_line()
        );
    }

    /// Expired has its own existing notice, shown the same way.
    #[test]
    fn an_expired_key_shows_its_own_notice() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        read(d, KeyLife::Expired, false, T0);
        read(d, KeyLife::Expired, false, T0 + GONE_READ_GAP_MS);
        let items = hl_key_gone(d, &hl_wallets(safe()));
        assert_eq!(
            Some(items[0].title.clone()),
            KeyLife::Expired.owner_notice().unwrap().title
        );
    }

    /// Listed again: the record goes and so does the notice.
    #[test]
    fn gone_when_listed_again() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        read(d, KeyLife::NoLongerListed, false, T0);
        read(d, KeyLife::NoLongerListed, false, T0 + GONE_READ_GAP_MS);
        assert_eq!(hl_key_gone(d, &hl_wallets(safe())).len(), 1);
        read(
            d,
            KeyLife::Working { until_ms: None },
            false,
            T0 + 2 * GONE_READ_GAP_MS,
        );
        assert!(load_gone(d, safe()).is_none());
        assert!(hl_key_gone(d, &hl_wallets(safe())).is_empty());
    }

    /// While a replacement (or a stop, or a decline) holds, nothing is counted; once it ends the
    /// count starts over, so a key Orbit's own add just made gets its first minute.
    #[test]
    fn nothing_during_a_replacement_and_a_fresh_minute_after_an_add() {
        let gone = |reads| {
            Some(crate::hl_key_life::Gone {
                state: "no_longer_listed".into(),
                key: key(),
                since_ms: T0,
                last_counted_ms: T0,
                reads,
            })
        };
        let life = Some((key(), KeyLife::NoLongerListed));
        assert_eq!(note_read(gone(5), life, true, T0 + 1), None, "quiet");
        let fresh = note_read(None, life, false, T0 + 10).unwrap();
        assert_eq!(fresh.reads, 1);
        assert_eq!(gone_life(&fresh), None, "the first minute");
        // Another key, or another state, starts over too.
        let other = note_read(
            gone(5),
            Some((Address::repeat_byte(9), KeyLife::NoLongerListed)),
            false,
            T0 + 1,
        )
        .unwrap();
        assert_eq!(other.reads, 1);
        assert_eq!(
            note_read(gone(5), life, false, T0 + GONE_READ_GAP_MS)
                .unwrap()
                .reads,
            6
        );
    }

    /// One fact once: not beside the stopped-key notice nor the orders alert.
    #[test]
    fn not_beside_the_stopped_notice_or_the_orders_alert() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        read(d, KeyLife::NoLongerListed, false, T0);
        read(d, KeyLife::NoLongerListed, false, T0 + GONE_READ_GAP_MS);
        crate::hl_agent::LocalStop::for_safe(d, safe())
            .engage()
            .unwrap();
        assert!(hl_key_gone(d, &hl_wallets(safe())).is_empty());
        let other = tempfile::tempdir().unwrap();
        let o = other.path();
        read(o, KeyLife::NoLongerListed, false, T0);
        read(o, KeyLife::NoLongerListed, false, T0 + GONE_READ_GAP_MS);
        crate::hl_monitor::save_watch_for_tests(
            o,
            safe(),
            &crate::hl_monitor::Watch {
                foreign: vec![crate::hl_monitor::Foreign {
                    kind: "open_order".into(),
                    coin: "HYPE".into(),
                    oid: Some(9),
                    tid: None,
                    side: Some("A".into()),
                    size: Some("2.5".into()),
                    price: Some("30".into()),
                    time_ms: 1,
                }],
                ..Default::default()
            },
        );
        assert!(hl_key_gone(o, &hl_wallets(safe())).is_empty());
    }

    /// Orbit's own removal, executed before the agent finalized it: the stopped-key notice with the
    /// removal line, under its own id, from the first read; never "no longer lists"; nothing
    /// recorded. After finalize the recorded stop shows the same notice and this one steps aside.
    #[test]
    fn an_executed_removal_before_finalize_shows_the_removal_notice() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        crate::owner::hyperliquid_signer::save_removal(
            d,
            &crate::owner::hyperliquid_signer::Removal {
                machine: "hyperevm-safe".into(),
                safe: safe(),
                operator: key(),
                names: vec![],
                root: None,
                batch: None,
                created_at_ms: T0 - 1,
                agent: None,
            },
        )
        .unwrap();
        // The decline that started the removal doesn't silence the count.
        assert!(!crate::hl_key_life::count_quiet(
            d,
            "hyperevm-safe",
            safe(),
            Some(key())
        ));
        read(d, KeyLife::NoLongerListed, false, T0);
        // One flaky empty list never says "removed".
        assert!(hl_key_gone(d, &hl_wallets(safe())).is_empty());
        assert_eq!(gone_note(d, "hyperevm-safe", safe()), None);
        read(d, KeyLife::NoLongerListed, false, T0 + GONE_READ_GAP_MS);
        let items = hl_key_gone(d, &hl_wallets(safe()));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, format!("{HL_STOPPED_PREFIX}{:#x}", safe()));
        assert_eq!(items[0].title, super::super::HL_KEY_STOPPED_TITLE);
        assert!(
            items[0]
                .detail
                .as_deref()
                .unwrap()
                .ends_with(super::super::HL_KEY_REMOVED_LINE)
        );
        assert_eq!(items[0].technical["stop"], "removal");
        assert!(!crate::hl_agent::LocalStop::for_safe(d, safe()).engaged());
        assert_eq!(
            gone_note(d, "hyperevm-safe", safe()).as_deref(),
            Some(crate::hl_agent::SIGNER_STOPPED_DETAIL)
        );
        crate::hl_agent::LocalStop::for_safe(d, safe())
            .engage()
            .unwrap();
        assert!(hl_key_gone(d, &hl_wallets(safe())).is_empty());
    }

    /// A replacement keeps the notice back only while it is plausibly in flight: one made just now
    /// does; one left longer than the bound (unapproved, or executed and never listed) doesn't, nor
    /// one whose new key is listed. So a key that really expired reaches Needs you.
    #[test]
    fn an_old_abandoned_replacement_never_silences_an_expired_key() {
        use crate::hl_key_life::{REPLACEMENT_QUIET_MS, replacement_in_flight};
        use crate::owner::hyperliquid_signer as route;
        let made = T0;
        let step = route::Artifact {
            machine: "hyperevm-safe".into(),
            chain: "hyperevm".into(),
            chain_id: 999,
            safe: safe(),
            signers: vec![],
            preimage: crate::onboard::batch_show::BatchPreimage {
                safe: safe(),
                chain_id: 999,
                nonce: 4,
                calls: vec![],
                value_route: true,
            },
            safe_tx_hash: Default::default(),
            tx_builder_json: "{}".into(),
            from_block: 1,
            created_at_ms: made,
            simulation: "test".into(),
            replaces: Some(route::Replaces {
                key: Address::repeat_byte(0x77),
                old_listed: true,
                left: vec![],
                left_main: false,
            }),
            after_decline: false,
            resumes_line: false,
        };
        let mut seen = route::Seen::default();
        assert!(replacement_in_flight(Some(&step), &seen, made + 1));
        assert!(!replacement_in_flight(
            Some(&step),
            &seen,
            made + REPLACEMENT_QUIET_MS
        ));
        assert!(!replacement_in_flight(
            Some(&step),
            &seen,
            made + 24 * 60 * 60 * 1000
        ));
        seen.agents.insert(
            Address::repeat_byte(0x77),
            route::SeenAgent {
                name: "n".into(),
                first_seen_ms: made,
                last_seen_ms: made,
                valid_until_ms: None,
            },
        );
        assert!(
            !replacement_in_flight(Some(&step), &seen, made + 1),
            "listed"
        );
        assert!(!replacement_in_flight(None, &seen, made + 1));
        // Dated ahead of the clock: not in flight.
        let mut seen_none = route::Seen::default();
        seen_none.agents.clear();
        assert!(!replacement_in_flight(Some(&step), &seen_none, made - 1));
        // With no replacement in flight, the expired key reaches Needs you after two reads.
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        read(d, KeyLife::Expired, false, T0);
        read(d, KeyLife::Expired, false, T0 + GONE_READ_GAP_MS);
        assert_eq!(hl_key_gone(d, &hl_wallets(safe())).len(), 1);
    }
}
