use super::*;
use crate::pipeline::core_perp::CoreLimitOrder;
use crate::writes::corewriter::{CORE_WRITER, RawAction};
use alloy::primitives::Bytes;
use alloy::sol_types::{SolEvent, SolValue};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};

const MACHINE: &str = "hl_safe";

fn safe() -> Address {
    Address::repeat_byte(0x11)
}

fn hash(n: u64) -> B256 {
    B256::left_padding_from(&n.to_be_bytes())
}

fn order(tif: u8, cloid: u128) -> CoreLimitOrder {
    CoreLimitOrder {
        asset: 3,
        isBuy: tif == 3,
        limitPx: 300_000_000_000,
        sz: 10_000_000,
        reduceOnly: false,
        tif,
        cloid,
    }
}

fn action(o: &CoreLimitOrder) -> Vec<u8> {
    let mut a = vec![1u8, 0, 0, 1];
    a.extend(o.abi_encode());
    a
}

fn log_for(user: Address, data: Vec<u8>) -> Log {
    Log {
        inner: alloy::primitives::Log {
            address: CORE_WRITER,
            data: RawAction {
                user,
                data: Bytes::from(data),
            }
            .encode_log_data(),
        },
        ..Default::default()
    }
}

fn mined(block: u64, logs: Vec<Log>) -> Mined {
    Mined {
        success: true,
        block: Some(block),
        logs,
    }
}

/// A row as an earlier version wrote it: no order block.
fn old_row(store: &Mutex<IndexerStore>, key: &str, n: u64, result: Value) {
    store
        .lock()
        .unwrap()
        .insert_execution(&ExecutionRow {
            idempotency_key: key.into(),
            machine: MACHINE.into(),
            initiator: "agent".into(),
            sim_receipt_id: "sim".into(),
            tx_hash: Some(format!("{:#x}", hash(n))),
            status: "success".into(),
            gas_used: Some(1),
            block: Some(n),
            decoded_events_json: "[]".into(),
            result_json: result.to_string(),
            ts_unix: i64::try_from(n).unwrap(),
            policy_json: None,
        })
        .unwrap();
}

fn stored(store: &Mutex<IndexerStore>, key: &str) -> Value {
    let row = store.lock().unwrap().get_execution(key).unwrap().unwrap();
    serde_json::from_str(&row.result_json).unwrap()
}

fn setup() -> (tempfile::TempDir, Mutex<IndexerStore>) {
    let dir = tempfile::tempdir().unwrap();
    let store = IndexerStore::open(&dir.path().join("t.db")).unwrap();
    (dir, Mutex::new(store))
}

fn plain() -> Value {
    json!({"status": "success", "activity_provenance": {"summary": {"action": "hyperliquid.place_limit_order"}}})
}

#[test]
fn a_limit_and_an_ioc_order_get_the_block_a_new_send_stores() {
    for (tif, c) in [(2u8, 0x21u128), (3, 0x31)] {
        let o = order(tif, c);
        let block = block_from_logs(&[log_for(safe(), action(&o))], safe()).unwrap();
        let ev = crate::writes::corewriter::capture(&[log_for(safe(), action(&o))], safe());
        assert_eq!(
            block,
            crate::pipeline::core_perp::enqueued_block(Some(&ev), safe())
        );
        assert_eq!(block["execution"], "enqueued");
        assert_eq!(block["order"]["cloid"], format!("{c:#034x}"));
        assert_eq!(block["order"]["tif"], tif);
        assert_eq!(block["order"]["is_buy"], tif == 3);
        assert_eq!(block["order"]["sz_wire"], "10000000");
        assert_eq!(block["order"]["limit_px_wire"], "300000000000");
    }
    // An order without a client id is never claimed.
    assert!(block_from_logs(&[log_for(safe(), action(&order(2, 0)))], safe()).is_none());
    // Another account's order is never this Safe's.
    let other = log_for(Address::repeat_byte(2), action(&order(2, 1)));
    assert!(block_from_logs(&[other], safe()).is_none());
}

#[tokio::test]
async fn an_old_row_gets_the_block_and_nothing_else_changes() {
    let (dir, store) = setup();
    old_row(&store, "a", 10, plain());
    let o = order(2, 0x21);
    let out = run(dir.path(), &store, MACHINE, safe(), 0, BUDGET, |h| {
        let logs = vec![log_for(safe(), action(&o))];
        async move { (h == hash(10)).then(|| mined(10, logs)) }
    })
    .await;
    assert_eq!(out.filled, 1, "{out:?}");
    let mut now = stored(&store, "a");
    assert_eq!(
        now["core_order"]["order"]["cloid"],
        format!("{:#034x}", 0x21)
    );
    now.as_object_mut().unwrap().remove("core_order");
    assert_eq!(now, plain(), "only the order block is written");
    assert!(load_marker(dir.path(), safe()).done);
}

#[tokio::test]
async fn a_row_that_has_its_block_is_never_read() {
    let (dir, store) = setup();
    let with = json!({"status": "success", "core_order": {"execution": "enqueued", "order": {"cloid": "0x01"}}});
    old_row(&store, "new", 10, with.clone());
    let fetched = AtomicUsize::new(0);
    let out = run(dir.path(), &store, MACHINE, safe(), 0, BUDGET, |_| {
        fetched.fetch_add(1, Ordering::SeqCst);
        async { None }
    })
    .await;
    assert_eq!(fetched.load(Ordering::SeqCst), 0);
    assert_eq!(out, Outcome::default());
    assert_eq!(stored(&store, "new"), with);
    assert!(load_marker(dir.path(), safe()).done);
}

#[tokio::test]
async fn an_unreadable_receipt_leaves_the_row_and_is_tried_three_starts_at_most() {
    let (dir, store) = setup();
    old_row(&store, "a", 10, plain());
    let fetched = AtomicUsize::new(0);
    for start in 1..=4u8 {
        let out = run(dir.path(), &store, MACHINE, safe(), 0, BUDGET, |_| {
            fetched.fetch_add(1, Ordering::SeqCst);
            async { None }
        })
        .await;
        let marker = load_marker(dir.path(), safe());
        if start <= MAX_ATTEMPTS {
            assert_eq!(out.unreadable, 1);
            assert_eq!(marker.attempts["a"], start);
        } else {
            assert_eq!(out, Outcome::default());
        }
        assert_eq!(marker.done, start >= MAX_ATTEMPTS, "start {start}");
        assert_eq!(stored(&store, "a"), plain(), "the row stays as it was");
    }
    assert_eq!(fetched.load(Ordering::SeqCst), usize::from(MAX_ATTEMPTS));
}

#[tokio::test]
async fn several_actions_a_revert_or_another_block_give_no_block() {
    let (dir, store) = setup();
    old_row(&store, "two", 10, plain());
    old_row(&store, "reverted", 11, plain());
    old_row(&store, "moved", 12, plain());
    old_row(&store, "swap", 13, plain());
    let fetched = AtomicUsize::new(0);
    let fetch = |h: B256| {
        fetched.fetch_add(1, Ordering::SeqCst);
        let one = log_for(safe(), action(&order(2, 1)));
        let two = log_for(safe(), action(&order(2, 2)));
        async move {
            Some(if h == hash(10) {
                mined(10, vec![one, two])
            } else if h == hash(11) {
                Mined {
                    success: false,
                    ..mined(11, vec![one])
                }
            } else if h == hash(12) {
                mined(99, vec![one])
            } else {
                mined(13, vec![])
            })
        }
    };
    let out = run(dir.path(), &store, MACHINE, safe(), 0, BUDGET, fetch).await;
    assert_eq!(out.settled, 4, "{out:?}");
    assert_eq!(out.filled, 0);
    for key in ["two", "reverted", "moved", "swap"] {
        assert_eq!(stored(&store, key), plain(), "{key}");
    }
    // Settled rows are never read again.
    let again = run(dir.path(), &store, MACHINE, safe(), 0, BUDGET, fetch).await;
    assert_eq!(again, Outcome::default());
    assert_eq!(fetched.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn one_start_reads_at_most_the_cap_and_rows_before_the_watch_are_not_read() {
    let (dir, store) = setup();
    let n = u64::try_from(MAX_RECEIPTS_PER_START).unwrap() + 5;
    for i in 0..n {
        old_row(&store, &format!("r{i}"), 1_000 + i, plain());
    }
    old_row(&store, "before", 10, plain());
    let fetched = AtomicUsize::new(0);
    let fetch = |h: B256| {
        fetched.fetch_add(1, Ordering::SeqCst);
        assert_ne!(h, hash(10), "a row before the watch is never read");
        async { Some(mined(0, vec![])) }
    };
    let first = run(dir.path(), &store, MACHINE, safe(), 1_000, BUDGET, fetch).await;
    assert_eq!(first.left, 5, "{first:?}");
    assert_eq!(fetched.load(Ordering::SeqCst), MAX_RECEIPTS_PER_START);
    assert!(!load_marker(dir.path(), safe()).done);
    let second = run(dir.path(), &store, MACHINE, safe(), 1_000, BUDGET, fetch).await;
    assert_eq!(second.left, 0, "{second:?}");
    assert_eq!(fetched.load(Ordering::SeqCst), MAX_RECEIPTS_PER_START + 5);
    assert!(load_marker(dir.path(), safe()).done);
}

#[tokio::test]
async fn past_its_time_budget_it_stops_and_leaves_the_rest_for_the_next_start() {
    let (dir, store) = setup();
    old_row(&store, "a", 10, plain());
    let out = run(
        dir.path(),
        &store,
        MACHINE,
        safe(),
        0,
        Duration::ZERO,
        |_| async { panic!("nothing is read past the budget") },
    )
    .await;
    assert_eq!(out.left, 1);
    assert!(!load_marker(dir.path(), safe()).done);
}

/// A HYPE purchase and sale as 0.1.18 recorded them: a block that doesn't say which order. The
/// order comes from the transaction's own log, also when an earlier repair said it was done.
#[tokio::test]
async fn a_spot_row_with_a_block_but_no_order_gets_its_order() {
    let (dir, store) = setup();
    let old =
        json!({"status": "success", "core_order": {"execution": "enqueued", "status_line": "x"}});
    let spot = |is_buy| CoreLimitOrder {
        asset: 10_107,
        isBuy: is_buy,
        limitPx: 2_500_000_000,
        sz: 50_000_000,
        reduceOnly: false,
        tif: 3,
        cloid: crate::tools::perp_order::cloid_for(10_107, 0),
    };
    old_row(&store, "buy", 10, old.clone());
    old_row(&store, "sell", 11, old.clone());
    old_row(&store, "unread", 12, old.clone());
    let earlier = dir.path().join("hyperliquid");
    std::fs::create_dir_all(&earlier).unwrap();
    std::fs::write(
        earlier.join(format!("core-order-backfill-v2-{:x}.json", safe())),
        json!({"done": true}).to_string(),
    )
    .unwrap();
    let out = run(dir.path(), &store, MACHINE, safe(), 0, BUDGET, |h| {
        let found = [(10u64, true), (11, false)]
            .into_iter()
            .find(|(n, _)| hash(*n) == h)
            .map(|(n, is_buy)| mined(n, vec![log_for(safe(), action(&spot(is_buy)))]));
        async move { found }
    })
    .await;
    assert_eq!((out.filled, out.unreadable), (2, 1), "{out:?}");
    for (key, is_buy) in [("buy", true), ("sell", false)] {
        let order = &stored(&store, key)["core_order"]["order"];
        assert_eq!(order["asset"], 10_107);
        assert_eq!(order["is_buy"], is_buy);
        assert_eq!(order["cloid"], "0x00000000000000434c4f4944000277b0");
    }
    assert_eq!(
        stored(&store, "unread"),
        old,
        "a receipt not read changes nothing"
    );
}

/// Nearly every row: its order is recorded. The new pass leaves it exactly as it was and doesn't
/// even read its transaction, also when an earlier repair said it was done.
#[tokio::test]
async fn a_row_that_records_its_order_is_untouched_by_the_new_pass() {
    let (dir, store) = setup();
    let perp = action(&order(2, 0x21));
    let mut spot = order(3, crate::tools::perp_order::cloid_for(10_107, 0));
    spot.asset = 10_107;
    for (key, n, sent) in [("perp", 10, perp), ("spot", 11, action(&spot))] {
        let block = block_from_logs(&[log_for(safe(), sent)], safe()).unwrap();
        assert!(block["order"].is_object());
        let mut result = plain();
        result["core_order"] = block;
        old_row(&store, key, n, result);
    }
    let text = |key: &str| {
        let row = store.lock().unwrap().get_execution(key).unwrap().unwrap();
        row.result_json
    };
    let before = (text("perp"), text("spot"));
    let earlier = dir.path().join("hyperliquid");
    std::fs::create_dir_all(&earlier).unwrap();
    std::fs::write(
        earlier.join(format!("core-order-backfill-v2-{:x}.json", safe())),
        json!({"done": true}).to_string(),
    )
    .unwrap();
    let fetched = AtomicUsize::new(0);
    let out = run(dir.path(), &store, MACHINE, safe(), 0, BUDGET, |_| {
        fetched.fetch_add(1, Ordering::SeqCst);
        async { None }
    })
    .await;
    assert_eq!(fetched.load(Ordering::SeqCst), 0, "no receipt is read");
    assert_eq!(out, Outcome::default());
    assert_eq!((text("perp"), text("spot")), before, "byte for byte");
    assert!(load_marker(dir.path(), safe()).done);
}
