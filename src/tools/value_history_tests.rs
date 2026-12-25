use super::*;

fn usd(s: &str) -> Signed {
    Signed::parse_humanized(s, BASIS).unwrap()
}

fn row(ts: i64, nav: &str) -> SnapshotRow {
    SnapshotRow {
        machine: "m".into(),
        block: 1,
        ts_unix: ts,
        nav: nav.into(),
        nav_currency: "USD".into(),
        positions_json: "[]".into(),
        balances_json: "[]".into(),
        guardrails_json: "{}".into(),
        warnings_json: "[]".into(),
        nav_decimals: Some(6),
    }
}

fn point(ts: i64, usd_value: Option<&str>, partial: bool) -> CorePoint {
    CorePoint {
        ts_unix: ts,
        usd: usd_value.map(|v| usd(v).to_raw_string()),
        partial,
        spot_is_all: None,
    }
}

#[test]
fn core_for_matches_nearest_hour_and_last_of_day() {
    let pts = [
        point(3_600, Some("1"), false),
        point(7_000, Some("2"), false),
    ];
    assert_eq!(core_for(&pts, 7_200, 3_600).unwrap().ts_unix, 7_000);
    assert!(core_for(&pts, 20_000, 3_600).is_none());
    assert_eq!(core_for(&pts, 0, 86_400).unwrap().ts_unix, 7_000);
    assert!(core_for(&pts, 86_400, 86_400).is_none());
}

#[test]
fn evm_only_wallet_is_complete_with_zero_core() {
    let p = value_parts(&row(100, "1234.567"), false, false, None);
    assert!(!p.partial);
    assert_eq!(p.total, Some(usd("1234.567")));
    let j = parts_json(&p);
    assert_eq!(j["total"], "1234.56");
    assert_eq!(j["core"], "0.00");
    assert_eq!(j["in_flight"], "0.00");
}

#[test]
fn core_adds_to_usd_reference_total() {
    let c = point(100, Some("2200"), false);
    let p = value_parts(&row(100, "8034.10"), true, true, Some(&c));
    assert!(!p.partial);
    assert_eq!(parts_json(&p)["total"], "10234.10");
}

#[test]
fn missing_core_or_other_currency_is_partial() {
    let p = value_parts(&row(100, "10"), true, true, None);
    assert!(p.partial);
    assert_eq!(p.core, None);
    assert_eq!(p.total, None);
    let c = point(100, Some("5"), false);
    let p = value_parts(&row(100, "10"), true, false, Some(&c));
    assert!(p.partial);
    assert_eq!(p.total, None);
    let c = point(100, Some("5"), true);
    let p = value_parts(&row(100, "10"), true, true, Some(&c));
    assert!(p.partial);
    assert_eq!(p.total, Some(usd("15")));
}

#[test]
fn in_flight_scales_and_unvalued_marks_partial() {
    let mut r = row(100, "10");
    r.guardrails_json = r#"{"in_flight_valuation":[{"op_id":"a","value_raw":"2500000"}]}"#.into();
    let p = value_parts(&r, false, true, None);
    assert!(!p.partial);
    assert_eq!(shown(p.in_flight), "2.50");
    r.guardrails_json = r#"{"in_flight_unvalued":["b"]}"#.into();
    assert!(value_parts(&r, false, true, None).partial);
    r.guardrails_json = r#"{"in_flight_valuation":[{"op_id":"a","value_raw":"1"}]}"#.into();
    r.nav_decimals = None;
    assert!(value_parts(&r, false, true, None).partial);
}

#[test]
fn warnings_mark_partial() {
    let mut r = row(100, "10");
    r.warnings_json = r#"["price stale"]"#.into();
    assert!(value_parts(&r, false, true, None).partial);
}

#[test]
fn shown_cuts_and_never_shows_negative_zero() {
    assert_eq!(shown(usd("1.999")), "1.99");
    assert_eq!(shown(usd("-1.5")), "-1.50");
    assert_eq!(shown(usd("-0.001")), "0.00");
    assert_eq!(shown(Signed::ZERO), "0.00");
}

#[test]
fn sum_wallets_marks_missing_wallet_partial() {
    let a = vec![
        value_parts(&row(3_600, "1"), false, true, None),
        value_parts(&row(7_300, "2"), false, true, None),
    ];
    let b = vec![value_parts(&row(7_250, "3"), false, true, None)];
    let s = sum_wallets(&[a, b], 3_600);
    assert_eq!(s.len(), 2);
    assert!(s[0].partial);
    assert_eq!((s[0].total, s[0].evm, s[0].core), (None, None, None));
    assert_eq!(s[1].at, 7_300);
    assert!(!s[1].partial);
    assert_eq!(s[1].total, Some(usd("5")));
}

#[test]
fn since_yesterday_needs_a_reading_twenty_hours_old() {
    let now = 200_000;
    let young = vec![value_parts(&row(now - 3_600, "5"), false, true, None)];
    assert!(since_yesterday(&young, now).is_null());
    let pts = vec![
        value_parts(&row(now - 25 * 3_600, "100"), false, true, None),
        value_parts(&row(now - 24 * 3_600, "90"), false, true, None),
        value_parts(&row(now - 60, "95.5"), false, true, None),
    ];
    let j = since_yesterday(&pts, now);
    assert_eq!(j["change"], "5.50");
    assert_eq!(j["from_at"], now - 24 * 3_600);
    assert_eq!(j["partial"], false);
    let down = vec![
        pts[1].clone(),
        value_parts(&row(now, "80"), false, true, None),
    ];
    assert_eq!(since_yesterday(&down, now)["change"], "-10.00");
}

#[test]
fn a_change_in_how_money_is_counted_is_never_shown_as_a_gain() {
    let now = 200_000;
    let at = |ago_h: i64, nav: &str, old_count: bool| {
        let mut p = value_parts(&row(now - ago_h * 3_600, nav), false, true, None);
        p.old_count = old_count;
        p
    };
    let across = vec![at(24, "100", true), at(0, "900", false)];
    let j = since_yesterday(&across, now);
    assert!(j["change"].is_null(), "{j}");
    assert_eq!(j["partial"], true);
    assert_eq!(j["note"], COUNTED_DIFFERENTLY);
    assert_eq!(old_count_note(&across), Some(OLD_COUNT_NOTE));
    // All wallets together carry it too.
    let other = vec![at(24, "5", false), at(0, "5", false)];
    let all = sum_wallets(&[across.clone(), other.clone()], 3_600);
    assert!(since_yesterday(&all, now)["change"].is_null());
    // The same way of counting on both sides compares as before.
    let j = since_yesterday(&other, now);
    assert_eq!(j["change"], "0.00");
    assert!(j["note"].is_null() && old_count_note(&other).is_none());
    let old = vec![at(24, "100", true), at(0, "101", true)];
    assert_eq!(since_yesterday(&old, now)["change"], "1.00");
}

/// The owner page's tests read this file as get_history's answer, so its field names must be the real
/// ones: none missing, none extra.
#[tokio::test]
async fn the_pages_sample_has_the_field_names_of_a_real_answer() {
    use rmcp::handler::server::wrapper::Parameters;
    type Names<'a> = std::collections::BTreeSet<&'a String>;
    fn names(v: &serde_json::Value) -> Names<'_> {
        v.as_object().expect("an object").keys().collect()
    }
    // Some names are only on some points, so all points count together.
    fn point_names(v: &serde_json::Value) -> Names<'_> {
        let points = v["series"].as_array().expect("a series");
        points.iter().flat_map(names).collect()
    }
    let sample: serde_json::Value = serde_json::from_str(include_str!(
        "../owner/web/src/console/fixtures/valueHistory.json"
    ))
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let service = crate::tools::tests::offline_service(dir.path()).await;
    let now = chrono::Utc::now().timestamp();
    for (ago_h, nav) in [(24, "100"), (0, "101")] {
        let mut reading = row(now - ago_h * 3_600, nav);
        reading.machine = "demo".into();
        if ago_h > 0 {
            reading.warnings_json = r#"["one price is missing"]"#.into();
        }
        let store = service.inner.indexer.lock().unwrap();
        store.insert_snapshot(&reading).unwrap();
    }
    for (kind, safe) in [("all", "*"), ("one", "demo")] {
        let args = serde_json::json!({"safe": safe, "resolution": "hourly"});
        let args = serde_json::from_value(args).unwrap();
        let answer = service.get_history(Parameters(args)).await.unwrap();
        let text = &answer.content[0].as_text().unwrap().text;
        let real: serde_json::Value = serde_json::from_str(text).unwrap();
        let shown = &sample[kind];
        assert_eq!(names(shown), names(&real), "{kind}");
        assert_eq!(point_names(shown), point_names(&real), "{kind} points");
        let since = "since_yesterday";
        assert_eq!(names(&shown[since]), names(&real[since]), "{kind} {since}");
    }
}

/// Event number `i` of a Safe, `i` seconds after `start`.
fn store_event(service: &crate::tools::Service, safe: &str, i: u64, start: i64) {
    let event = crate::indexer::store::EventRow {
        machine: safe.into(),
        block: 1_000 + i,
        tx_hash: format!("0x{i:064x}"),
        log_index: 0,
        kind: "PositionManaged".into(),
        initiator: "agent".into(),
        payload_json: serde_json::json!({"note": "x".repeat(700)}).to_string(),
        ts_unix: Some(start + i64::try_from(i).unwrap()),
    };
    let store = service.inner.indexer.lock().unwrap();
    assert!(store.insert_event(&event).unwrap());
}

/// One Safe has more events than a page reads: the list ends there for both Safes, so the other's
/// older events can't hide the gap, and the answer says how to go on.
#[tokio::test]
async fn a_safe_with_more_events_than_are_read_ends_the_list_for_every_safe() {
    use rmcp::handler::server::wrapper::Parameters;
    let dir = tempfile::tempdir().unwrap();
    let service = crate::tools::tests::offline_service_with(dir.path(), |s| {
        let mut other = s.machines["demo"].clone();
        other.default_context = false;
        other.safe = alloy::primitives::Address::with_last_byte(11);
        other.module = alloy::primitives::Address::with_last_byte(12);
        s.machines.insert("other".into(), other);
    })
    .await;
    let start = chrono::Utc::now().timestamp() - 10_000;
    for i in 0..750 {
        store_event(&service, "demo", i, start + 5_000);
    }
    for i in 0..5 {
        store_event(&service, "other", i, start);
    }
    let mut args = serde_json::json!({"safe": "*", "view": "events"});
    let (mut seen, mut last) = (Vec::new(), serde_json::Value::Null);
    for _ in 0..750 {
        let typed = serde_json::from_value(args.clone()).unwrap();
        let answer = service.get_history(Parameters(typed)).await;
        let page = crate::tools::compact_result::on_wire("get_history", args.as_object(), answer);
        let text = page.unwrap().content[0].as_text().unwrap().text.clone();
        last = serde_json::from_str(&text).unwrap();
        for e in last["events"].as_array().unwrap() {
            seen.push((
                e["safe"].as_str().unwrap().to_owned(),
                e["block"].as_u64().unwrap(),
            ));
        }
        let Some(next) = last["next_cursor"].as_str() else {
            break;
        };
        args["cursor"] = next.into();
    }
    let expected: Vec<_> = (1_050..1_750)
        .rev()
        .map(|b| ("demo".to_owned(), b))
        .collect();
    assert_eq!(seen, expected);
    assert_eq!(last["truncated"], true);
    assert!(last["more"].as_str().unwrap().contains("earlier `to`"));
}

/// A long list of events, as long as agents have received, comes in readable pages on the wire:
/// page after page gives each event once, also past the tool's own limit of 500. The owner page's
/// call keeps getting them in one piece.
#[tokio::test]
async fn a_long_list_of_events_comes_in_pages_that_together_are_all_of_them() {
    use rmcp::handler::server::wrapper::Parameters;
    let dir = tempfile::tempdir().unwrap();
    let service = crate::tools::tests::offline_service(dir.path()).await;
    let now = chrono::Utc::now().timestamp();
    for i in 0..620u64 {
        store_event(&service, "demo", i, now - 1_000);
    }
    let ask = |args: serde_json::Value| {
        let service = &service;
        async move {
            let typed = serde_json::from_value(args).unwrap();
            service.get_history(Parameters(typed)).await
        }
    };
    let first = serde_json::json!({"safe": "demo", "view": "events"});
    let whole = ask(first.clone()).await.unwrap();
    let whole = &whole.content[0].as_text().unwrap().text;
    assert!(whole.len() > 400_000, "{}", whole.len());
    let whole: serde_json::Value = serde_json::from_str(whole).unwrap();
    assert_eq!(
        (&whole["count"], &whole["next_cursor"]),
        (&500.into(), &serde_json::Value::Null)
    );

    let (mut args, mut seen) = (first, Vec::new());
    for _ in 0..620 {
        let answer = ask(args.clone()).await;
        let page = crate::tools::compact_result::on_wire("get_history", args.as_object(), answer);
        let text = page.unwrap().content[0].as_text().unwrap().text.clone();
        assert!(text.len() < 35_000, "{}", text.len());
        let page: serde_json::Value = serde_json::from_str(&text).unwrap();
        for e in page["events"].as_array().unwrap() {
            seen.push(e["block"].as_u64().unwrap());
        }
        let Some(next) = page["next_cursor"].as_str() else {
            assert_eq!(page["truncated"], false);
            break;
        };
        args["cursor"] = next.into();
    }
    assert_eq!(seen, (1_000..1_620).rev().collect::<Vec<u64>>());
    // A cursor from somewhere else is refused, and says how to go on.
    let e = ask(serde_json::json!({"safe": "demo", "view": "events", "cursor": "00"})).await;
    assert!(e.unwrap_err().message.contains("without `cursor`"));
}
