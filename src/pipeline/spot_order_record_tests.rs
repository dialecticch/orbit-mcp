//! A HYPE purchase or sale through Orbit, from the bytes the reviewed instruction sends, over the
//! stored record, to the order check. Before this, the record held no order for them, so a fill of
//! Orbit's own purchase read as an order Orbit didn't send. No order is built by hand here.

use super::*;
use crate::broadcast_outcome::exec_status::UNKNOWN_BROADCAST;

const HYPE: u32 = 10_107;
/// The client id Hyperliquid shows on every HYPE purchase: the instruction fixes the slot.
const REAL_ID: u128 = 0x0000_0000_0000_0043_4c4f_4944_0002_77b0;
/// 0.5 HYPE at 25 USDC, in the instruction's wire units.
const SIZE: u64 = 50_000_000;
const PRICE: u64 = 2_500_000_000;

fn hype(is_buy: bool) -> CoreLimitOrder {
    let o = order(HYPE, is_buy, PRICE, SIZE, false, 3);
    assert_eq!(o.cloid, REAL_ID);
    o
}

fn evidence(o: &CoreLimitOrder) -> CoreWriterEvidence {
    let mut action = vec![1u8, 0, 0, 1];
    action.extend(o.abi_encode());
    CoreWriterEvidence {
        account: safe(),
        actions: vec![action.into()],
        complete: true,
        dropped_ours: false,
    }
}

fn hype_fill(side: &str, px: &str, oid: u64, time: u64) -> Value {
    fill("@107", side, px, "0.5", oid, 1_000 + oid, REAL_ID, time)
}

#[tokio::test]
async fn a_hype_purchase_and_a_sale_through_orbit_raise_no_stop() {
    let (_d, store) = store();
    send(&store, "buy", hype(true), 1_000, true);
    send(&store, "sell", hype(false), 1_020, true);
    let mut w = watch();
    let fills = json!([
        hype_fill("B", "24.9", 1, 1_002_000),
        hype_fill("A", "25.1", 2, 1_022_000)
    ]);
    let found = check(&store, &mut w, &[], &fills, 1_090_000).await;
    assert!(found.is_empty(), "{found:?}");
}

/// The answer to the send was lost: what was sent is kept beside it, for both directions and in
/// both places it can be kept.
#[tokio::test]
async fn a_hype_order_whose_answer_was_lost_is_still_orbits() {
    for (is_buy, side) in [(true, "B"), (false, "A")] {
        let (_d, store) = store();
        send(&store, "lost", hype(is_buy), 1_000, false);
        let ev = evidence(&hype(is_buy));
        let sent = core_order_sent(Some(&ev), safe(), UNKNOWN_BROADCAST, 999_000)
            .expect("what was sent is noted");
        persist_core_order_sent(&store, "lost", &sent);
        let mut w = watch();
        let fills = json!([hype_fill(side, "25.0", 1, 1_002_000)]);
        let found = check(&store, &mut w, &[], &fills, 1_030_000).await;
        assert!(found.is_empty(), "{side}: {found:?}");

        // No execution row at all: the operation row keeps it.
        store
            .record_operation(&crate::indexer::store::OperationRow {
                id: "gone".into(),
                machine: MACHINE.into(),
                kind: "core_order".into(),
                status: crate::reliability::status::SEND_UNCONFIRMED.into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: None,
                detail_json: "{}".into(),
                created_unix: 1_000,
                updated_unix: 1_000,
            })
            .unwrap();
        let store = std::sync::Mutex::new(store);
        persist_lost_answer_order(&store, Some(&ev), safe(), "gone", 999_000);
        let op = store
            .lock()
            .unwrap()
            .get_operation("gone")
            .unwrap()
            .unwrap();
        let sends = crate::hl_monitor::operation_sends(&[op], &[]);
        assert_eq!(sends.len(), 1, "{side}");
        assert_eq!(
            (sends[0].asset, sends[0].is_buy, sends[0].cloid),
            (HYPE, is_buy, REAL_ID)
        );
    }
}

/// Two equal purchases within a minute: each send has one order. A third with the same client id,
/// market, size and price, which Orbit didn't send, still raises the alert.
#[tokio::test]
async fn equal_purchases_close_together_claim_one_order_each() {
    let (_d, store) = store();
    send(&store, "first", hype(true), 1_000, true);
    send(&store, "second", hype(true), 1_020, true);
    let mut w = watch();
    let two = vec![
        hype_fill("B", "24.9", 1, 1_002_000),
        hype_fill("B", "24.9", 2, 1_022_000),
    ];
    let found = check(&store, &mut w, &[], &json!(two), 1_030_000).await;
    assert!(found.is_empty(), "{found:?}");
    let mut three = two;
    three.push(hype_fill("B", "24.9", 3, 1_025_000));
    let found = check(&store, &mut w, &[], &json!(three), 1_090_000).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].oid, Some(3));
    // The same when all three are seen for the first time at once.
    let mut w = watch();
    let found = check(&store, &mut w, &[], &json!(three), 1_090_000).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].oid, Some(3));
}

/// Two equal purchases hours apart, and a foreign one between them.
#[tokio::test]
async fn equal_purchases_hours_apart_claim_one_order_each() {
    let (_d, store) = store();
    send(&store, "morning", hype(true), 1_000, true);
    let mut w = watch();
    let morning = hype_fill("B", "24.9", 1, 1_002_000);
    let found = check(&store, &mut w, &[], &json!([morning]), 1_030_000).await;
    assert!(found.is_empty(), "{found:?}");
    send(&store, "evening", hype(true), 30_000, true);
    let evening = hype_fill("B", "24.9", 2, 30_002_000);
    let found = check(&store, &mut w, &[], &json!([morning, evening]), 30_030_000).await;
    assert!(found.is_empty(), "{found:?}");
    let between = hype_fill("B", "24.9", 3, 15_000_000);
    let all = json!([morning, between, evening]);
    let found = check(&store, &mut w, &[], &all, 30_090_000).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].oid, Some(3));
}

/// A spot order that differs in one thing from what Orbit sent is not Orbit's.
#[tokio::test]
async fn a_hype_order_orbit_did_not_send_still_raises_the_alert() {
    let own = || hype_fill("B", "24.9", 1, 1_002_000);
    let with = |key: &str, value: Value| {
        let mut f = own();
        f[key] = value;
        f
    };
    for (what, foreign) in [
        ("another market", with("coin", json!("@1"))),
        ("the other side", with("side", json!("A"))),
        ("more than was sent", with("sz", json!("0.51"))),
        ("above the highest price", with("px", json!("25.01"))),
        ("no client id", with("cloid", Value::Null)),
        ("before the send", with("time", json!(990_000))),
        ("long after the send", with("time", json!(1_100_000))),
    ] {
        let (_d, store) = store();
        send(&store, "buy", hype(true), 1_000, true);
        let mut w = watch();
        let found = check(&store, &mut w, &[], &json!([foreign]), 1_200_000).await;
        assert_eq!(found.len(), 1, "{what}: {found:?}");
    }
}

/// The perp order slots are told apart by client id: a spot order takes none of them.
#[test]
fn a_hype_order_takes_no_perp_order_slot() {
    let (_d, store) = store();
    send(&store, "buy", hype(true), 1_000, true);
    let rows = store.executions(Some(MACHINE), 0, u32::MAX).unwrap();
    let recorded = crate::tools::perp_order::recorded_cloids(&rows);
    assert_eq!(recorded.keys().copied().collect::<Vec<_>>(), [REAL_ID]);
    for asset in [0, 3, 107, GOLD] {
        for slot in crate::perp_markets::ORDER_SLOTS {
            assert_ne!(cloid(asset, slot), REAL_ID);
        }
    }
}
