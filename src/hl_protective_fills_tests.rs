use super::*;
use crate::indexer::store::IndexerStore;

fn temp_store() -> (tempfile::TempDir, Mutex<IndexerStore>) {
    let dir = tempfile::tempdir().unwrap();
    let store = IndexerStore::open(&dir.path().join("idx.sqlite3")).unwrap();
    (dir, Mutex::new(store))
}

/// A placing row as `protect_position` writes it (one leg).
fn placing(store: &Mutex<IndexerStore>, id: &str, oid: u64, kind: &str, created: i64) {
    let row = OperationRow {
        id: id.into(),
        machine: "demo".into(),
        kind: KIND.into(),
        status: status::EXECUTED.into(),
        reason_code: None,
        reason: Some("Stop-loss on BTC".into()),
        remediation: None,
        tx_hash: None,
        created_unix: created,
        updated_unix: created,
        detail_json: json!({"label": "Stop-loss on BTC",
            "detail": {"market": "BTC-PERP", "kind": kind, "trigger": "61000", "oid": oid,
                       "response": {"statuses": ["waitingForTrigger"]}},
            "activity": {"category": "operations", "kind": KIND, "chain": "hyperevm"}})
        .to_string(),
    };
    store.lock().unwrap().record_operation(&row).unwrap();
}

fn fill(oid: u64, tid: u64, sz: &str, px: &str, pnl: &str, fee: &str, time: u64) -> Value {
    json!({"coin": "BTC", "px": px, "sz": sz, "side": "A", "time": time, "startPosition": "0.02",
           "dir": "Close Long", "closedPnl": pnl, "hash": "0x00", "oid": oid, "crossed": true,
           "fee": fee, "tid": tid, "feeToken": "USDC"})
}

fn op(store: &Mutex<IndexerStore>, id: &str) -> Option<(OperationRow, Value)> {
    let r = store.lock().unwrap().get_operation(id).unwrap()?;
    let d = serde_json::from_str(&r.detail_json).unwrap();
    Some((r, d))
}

fn run(
    store: &Mutex<IndexerStore>,
    protective: &[u64],
    fills: Value,
    orders: &[Value],
    now_ms: u64,
    status: Value,
) -> usize {
    let asked = std::cell::Cell::new(0);
    let set: BTreeSet<u64> = protective.iter().copied().collect();
    futures::executor::block_on(crate::hl_monitor::record_protective_outcomes(
        store,
        "demo",
        &set,
        &fills,
        orders,
        now_ms,
        |_| {
            asked.set(asked.get() + 1);
            let s = status.clone();
            async move { Ok(s) }
        },
    ));
    asked.get()
}

const T0: i64 = 1_000;
const NOW: u64 = 2_000_000;

#[test]
fn a_triggered_stop_fill_closes_the_placing_row_and_adds_its_own_row() {
    let (_d, store) = temp_store();
    placing(&store, "hl-protect-1-0-sl", 4242, "sl", T0);
    let fills = json!([fill(
        4242, 41, "0.01", "61250", "-18.75", "0.275625", 1_900_000
    )]);
    assert_eq!(
        run(&store, &[4242], fills.clone(), &[], NOW, json!({})),
        0,
        "no extra read"
    );
    let (row, d) = op(&store, "hl-protective-fill-4242").expect("fill row");
    assert_eq!(row.kind, KIND);
    assert_eq!(row.status, status::EXECUTED);
    assert_eq!(row.reason_code.as_deref(), Some("filled"));
    assert_eq!(
        row.reason.as_deref(),
        Some(
            "Your stop-loss on BTC was triggered and filled: 0.01 at an average price of 61250. Profit or loss on this close: -18.75 USDC, before 0.275625 USDC in fees."
        )
    );
    assert_eq!(d["detail"]["realised_pnl_usdc"], "-18.75");
    assert_eq!(d["detail"]["last_fill_ms"], 1_900_000);
    assert_eq!(d["activity"]["chain"], "hyperevm");
    let (placed, pd) = op(&store, "hl-protect-1-0-sl").unwrap();
    assert_eq!(placed.status, status::EXECUTED);
    assert_eq!(pd["trigger_outcome"]["state"], "filled");
    assert_eq!(
        pd["trigger_outcome"]["fill_operation"],
        "hl-protective-fill-4242"
    );
    assert_eq!(placed.reason, row.reason);
    // Read again next minute: nothing changes, nothing counted twice.
    let key = |r: OperationRow| {
        format!(
            "{:?}",
            (
                r.status,
                r.reason_code,
                r.reason,
                r.detail_json,
                r.updated_unix
            )
        )
    };
    let before = (
        key(op(&store, "hl-protective-fill-4242").unwrap().0),
        key(placed),
    );
    run(&store, &[4242], fills, &[], NOW + 60_000, json!({}));
    assert_eq!(
        key(op(&store, "hl-protective-fill-4242").unwrap().0),
        before.0
    );
    assert_eq!(key(op(&store, "hl-protect-1-0-sl").unwrap().0), before.1);
}

#[test]
fn a_partly_filled_order_stays_open_and_adds_up_its_fills() {
    let (_d, store) = temp_store();
    placing(&store, "hl-protect-1-0-tp", 7, "tp", T0);
    let open = [json!({"coin": "BTC", "oid": 7})];
    run(
        &store,
        &[7],
        json!([fill(7, 1, "0.01", "62000", "5", "0.1", 1_000_000)]),
        &open,
        NOW,
        json!({}),
    );
    let (row, _) = op(&store, "hl-protective-fill-7").unwrap();
    assert_eq!(row.reason_code.as_deref(), Some("partly_filled"));
    assert_eq!(
        row.reason.as_deref(),
        Some(
            "Your take-profit on BTC was triggered and partly filled: 0.01 at an average price of 62000. Profit or loss so far: +5 USDC, before 0.1 USDC in fees. The rest of the order stays open."
        )
    );
    // The rest fills a minute later; the first fill is no longer in the window read.
    run(
        &store,
        &[7],
        json!([fill(7, 2, "0.03", "62100", "15.5", "0.3", 1_060_000)]),
        &[],
        NOW + 60_000,
        json!({}),
    );
    let (row, d) = op(&store, "hl-protective-fill-7").unwrap();
    assert_eq!(row.reason_code.as_deref(), Some("filled"));
    assert_eq!(d["detail"]["size"], "0.04");
    assert_eq!(d["detail"]["average_price"], "62075");
    assert_eq!(d["detail"]["realised_pnl_usdc"], "20.5");
    assert_eq!(d["detail"]["fees_usdc"], "0.4");
    assert_eq!(
        row.reason.as_deref(),
        Some(
            "Your take-profit on BTC was triggered and filled: 0.04 at an average price of 62075. Profit or loss on this close: +20.5 USDC, before 0.4 USDC in fees."
        )
    );
}

#[test]
fn an_order_gone_without_a_fill_gets_one_status_read() {
    let (_d, store) = temp_store();
    placing(&store, "hl-protect-1-0-sl", 9, "sl", T0);
    let cancelled =
        json!({"status": "order", "order": {"order": {"oid": 9}, "status": "reduceOnlyCanceled"}});
    assert_eq!(run(&store, &[9], json!([]), &[], NOW, cancelled.clone()), 1);
    let (row, d) = op(&store, "hl-protect-1-0-sl").unwrap();
    assert_eq!(d["trigger_outcome"]["state"], "no_longer_open");
    assert_eq!(
        row.reason.as_deref(),
        Some("Your stop-loss on BTC is no longer open at Hyperliquid. It ended without filling.")
    );
    assert!(op(&store, "hl-protective-fill-9").is_none());
    assert_eq!(
        run(&store, &[9], json!([]), &[], NOW + 60_000, cancelled),
        0,
        "asked once"
    );
}

#[test]
fn a_status_read_that_says_nothing_new_is_asked_again_only_an_hour_later() {
    let (_d, store) = temp_store();
    placing(&store, "hl-protect-1-0-sl", 9, "sl", T0);
    let unknown = json!({"status": "unknownOid"});
    assert_eq!(run(&store, &[9], json!([]), &[], NOW, unknown.clone()), 1);
    let (row, _) = op(&store, "hl-protect-1-0-sl").unwrap();
    assert_eq!(
        row.reason.as_deref(),
        Some("Stop-loss on BTC"),
        "sentence unchanged"
    );
    assert_eq!(
        run(&store, &[9], json!([]), &[], NOW + 60_000, unknown.clone()),
        0
    );
    assert_eq!(
        run(
            &store,
            &[9],
            json!([]),
            &[],
            NOW + STATUS_RECHECK_MS,
            unknown
        ),
        1
    );
}

#[test]
fn filled_before_the_window_says_so_without_numbers() {
    let (_d, store) = temp_store();
    placing(&store, "hl-perp-stop-abc", 5, "sl", T0);
    let filled = json!({"status": "order", "order": {"order": {"oid": 5}, "status": "filled"}});
    run(&store, &[5], json!([]), &[], NOW, filled);
    let (row, d) = op(&store, "hl-perp-stop-abc").unwrap();
    assert_eq!(d["trigger_outcome"]["state"], "filled");
    assert_eq!(
        row.reason.as_deref(),
        Some(
            "Your stop-loss on BTC was triggered and filled at Hyperliquid. Orbit couldn't read the price and size of the fill."
        )
    );
}

#[test]
fn what_is_never_asked_or_touched() {
    let (_d, store) = temp_store();
    // Still open; just placed; not one of Orbit's protective ids; another Safe's row.
    placing(&store, "hl-protect-1-0-sl", 1, "sl", T0);
    placing(
        &store,
        "hl-protect-2-0-sl",
        2,
        "sl",
        i64::try_from(NOW / 1000).unwrap() - 30,
    );
    placing(&store, "hl-protect-3-0-sl", 3, "sl", T0);
    let mut other = store
        .lock()
        .unwrap()
        .get_operation("hl-protect-3-0-sl")
        .unwrap()
        .unwrap();
    other.id = "hl-protect-4-0-sl".into();
    other.machine = "other".into();
    store.lock().unwrap().record_operation(&other).unwrap();
    let open = [json!({"coin": "BTC", "oid": 1})];
    let any = json!({"status": "order", "order": {"status": "canceled"}});
    assert_eq!(
        run(
            &store,
            &[1, 2],
            json!([fill(3, 9, "1", "1", "0", "0", 1)]),
            &open,
            NOW,
            any
        ),
        0
    );
    for id in [
        "hl-protect-1-0-sl",
        "hl-protect-2-0-sl",
        "hl-protect-3-0-sl",
        "hl-protect-4-0-sl",
    ] {
        let (_, d) = op(&store, id).unwrap();
        assert!(d.get("trigger_outcome").is_none(), "{id}");
    }
    assert!(op(&store, "hl-protective-fill-3").is_none());
}

#[test]
fn many_gone_orders_cost_at_most_three_reads_a_check() {
    let (_d, store) = temp_store();
    for oid in 1..=5 {
        placing(&store, &format!("hl-protect-{oid}-0-sl"), oid, "sl", T0);
    }
    let unknown = json!({"status": "unknownOid"});
    assert_eq!(
        run(
            &store,
            &[1, 2, 3, 4, 5],
            json!([]),
            &[],
            NOW,
            unknown.clone()
        ),
        3
    );
    assert_eq!(
        run(
            &store,
            &[1, 2, 3, 4, 5],
            json!([]),
            &[],
            NOW + 60_000,
            unknown
        ),
        2
    );
}

#[test]
fn decimals_add_up_exactly() {
    assert_eq!(fixed("-18.75").map(text).as_deref(), Some("-18.75"));
    assert_eq!(fixed("0.0000001").map(text).as_deref(), Some("0.0000001"));
    assert_eq!(fixed("1e5"), None);
    assert_eq!(fixed("-"), None);
}

#[test]
fn only_parsed_fill_values_are_kept() {
    let mut odd = fill(1, 7, "0.01", "61250.0", "-1", "0.1", 5);
    odd["coin"] = json!("BTC<script>");
    odd["feeToken"] = json!("USDC with words");
    odd["closedPnl"] = json!("lots");
    let kept = merged(None, &[&odd, &fill(1, 8, "1e3", "1", "0", "0", 6)]);
    assert_eq!(kept.len(), 1, "a fill whose size doesn't parse is dropped");
    assert_eq!(
        kept[0],
        json!({"tid": 7, "px": "61250", "sz": "0.01", "closedPnl": null, "fee": "0.1", "feeToken": null, "time": 5})
    );
}

#[test]
fn sums_that_would_overflow_give_no_totals() {
    let big = "9".repeat(20);
    let f = |tid| json!({"tid": tid, "px": big, "sz": big, "time": 1});
    assert_eq!(totals(&[f(1), f(2)]), None);
}

#[test]
fn the_fee_clause_names_the_reported_token_or_is_left_out() {
    let (_d, store) = temp_store();
    placing(&store, "hl-protect-1-0-sl", 21, "sl", T0);
    let mut f = fill(21, 1, "0.01", "61250", "12", "0.2", 1_000);
    f["feeToken"] = json!("HYPE");
    run(&store, &[21], json!([f.clone()]), &[], NOW, json!({}));
    assert_eq!(
        op(&store, "hl-protective-fill-21")
            .unwrap()
            .0
            .reason
            .as_deref(),
        Some(
            "Your stop-loss on BTC was triggered and filled: 0.01 at an average price of 61250. Profit or loss on this close: +12 USDC, before 0.2 HYPE in fees."
        )
    );
    placing(&store, "hl-protect-2-0-sl", 22, "sl", T0);
    let mut g = fill(22, 2, "0.01", "61250", "12", "0.2", 1_000);
    g.as_object_mut().unwrap().remove("feeToken");
    run(&store, &[22], json!([g]), &[], NOW, json!({}));
    assert_eq!(
        op(&store, "hl-protective-fill-22")
            .unwrap()
            .0
            .reason
            .as_deref(),
        Some(
            "Your stop-loss on BTC was triggered and filled: 0.01 at an average price of 61250. Profit or loss on this close: +12 USDC."
        )
    );
}

#[test]
fn a_stop_cancelled_by_liquidation_says_so() {
    let (_d, store) = temp_store();
    placing(&store, "hl-protect-1-0-sl", 31, "sl", T0);
    let answer = json!({"status": "order", "order": {"order": {"oid": 31}, "status": "liquidatedCanceled", "statusTimestamp": 1}});
    run(&store, &[31], json!([]), &[], NOW, answer);
    let (row, d) = op(&store, "hl-protect-1-0-sl").unwrap();
    assert_eq!(d["trigger_outcome"]["venue_status"], "liquidatedCanceled");
    assert_eq!(
        row.reason.as_deref(),
        Some(
            "Your stop-loss on BTC was cancelled at Hyperliquid when the position was liquidated."
        )
    );
}

#[test]
fn which_order_status_says_what() {
    for s in [
        "canceled",
        "marginCanceled",
        "reduceOnlyCanceled",
        "siblingFilledCanceled",
        "delistedCanceled",
        "selfTradeCanceled",
        "openInterestCapCanceled",
        "vaultWithdrawalCanceled",
        "scheduledCancel",
        "rejected",
        "tickRejected",
        "perpMarginRejected",
        "liquidatedCanceled",
    ] {
        assert!(
            matches!(
                from_status(&json!({"order": {"status": s}})),
                Some(Outcome::NoLongerOpen { .. })
            ),
            "{s}"
        );
    }
    assert_eq!(
        from_status(&json!({"order": {"status": "filled"}})),
        Some(Outcome::FilledUnread)
    );
    for s in ["open", "triggered", "somethingNew"] {
        assert_eq!(from_status(&json!({"order": {"status": s}})), None, "{s}");
    }
    assert_eq!(from_status(&json!({"status": "unknownOid"})), None);
}

#[test]
fn a_status_that_is_not_a_plain_name_is_not_read() {
    for s in ["canceled <b>", "x".repeat(41).as_str(), "re jected", ""] {
        assert_eq!(from_status(&json!({"order": {"status": s}})), None, "{s}");
    }
}
