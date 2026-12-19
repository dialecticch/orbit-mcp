//! The ledger keeps what Orbit sent to HyperCore, so the Hyperliquid order check and the order-slot
//! check can tell Orbit's own orders from someone else's.
//!
//! The execution row is written before the pipeline knows the Core order block. Without
//! `persist_core_order` the stored row has no `core_order`, `hl_monitor::module_sends` finds no
//! order at all, and every fill of an order the agent placed through Orbit reads as foreign and
//! stops Orbit's Hyperliquid key.

use super::*;
use crate::hl_monitor::{Ours, Watch, apply_claims, classify, module_sends, resolve_sends};
use crate::pipeline::core_perp::{CoreLimitOrder, enqueued_block};
use crate::writes::corewriter::CoreWriterEvidence;
use alloy::primitives::B256;
use alloy::sol_types::SolValue;
use serde_json::{Value, json};

const MACHINE: &str = "hl_safe";
const WINDOW_MS: u64 = 60_000;
const GOLD: u32 = 110_003;

fn safe() -> Address {
    Address::repeat_byte(0x11)
}

fn cloid(asset: u32, slot: u8) -> u128 {
    crate::tools::perp_order::cloid_for(asset, slot)
}

fn hex(c: u128) -> String {
    format!("{c:#034x}")
}

/// One order through the module, recorded the way the pipeline records it: the row as
/// `writes::execute` writes it (no `core_order`), then, with `persist`, the order block the
/// pipeline adds once the send succeeded.
fn send(store: &IndexerStore, key: &str, order: CoreLimitOrder, block: u64, persist: bool) {
    let result = ExecutionResult {
        timings: None,
        idempotency_key: key.into(),
        duplicate: false,
        status: "success".into(),
        tx_hash: Some(format!(
            "{:#x}",
            B256::left_padding_from(&block.to_be_bytes())
        )),
        gas_used: Some(1),
        block: Some(block),
        decoded_events: vec![],
        error: None,
        notes: None,
        gas: None,
        core_order: None,
        core_transfer: None,
    };
    let mut stored = serde_json::to_value(&result).unwrap();
    stored["activity_provenance"] = json!({"summary": {"action": "hyperliquid.place_limit_order"}});
    store
        .insert_execution(&crate::indexer::ExecutionRow {
            idempotency_key: key.into(),
            machine: MACHINE.into(),
            initiator: "agent".into(),
            sim_receipt_id: "sim".into(),
            tx_hash: result.tx_hash.clone(),
            status: "success".into(),
            gas_used: Some(1),
            block: Some(block),
            decoded_events_json: "[]".into(),
            result_json: stored.to_string(),
            ts_unix: i64::try_from(block).unwrap(),
            policy_json: None,
        })
        .unwrap();
    if !persist {
        return;
    }
    let mut action = vec![1u8, 0, 0, 1];
    action.extend(order.abi_encode());
    let evidence = CoreWriterEvidence {
        account: safe(),
        actions: vec![action.into()],
        complete: true,
        dropped_ours: false,
    };
    let mut result = result;
    result.core_order = Some(enqueued_block(Some(&evidence), safe()));
    persist_core_order(store, &result);
}

fn order(asset: u32, is_buy: bool, px: u64, sz: u64, reduce_only: bool, tif: u8) -> CoreLimitOrder {
    CoreLimitOrder {
        asset,
        isBuy: is_buy,
        limitPx: px,
        sz,
        reduceOnly: reduce_only,
        tif,
        cloid: cloid(asset, 0),
    }
}

fn store() -> (tempfile::TempDir, IndexerStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = IndexerStore::open(&dir.path().join("t.db")).unwrap();
    (dir, store)
}

/// The normal sends: a market buy that fills at once (BTC), a resting limit short on a HIP-3
/// market (xyz:GOLD) that fills ten minutes later, and a close of the BTC position.
fn normal_sends(store: &IndexerStore, persist: bool) {
    // Block n is at n seconds; the check started at 500 s.
    send(
        store,
        "btc-open",
        order(0, true, 4_400_000_000_000, 621_000, false, 3),
        1_000,
        persist,
    );
    send(
        store,
        "gold-short",
        order(GOLD, false, 363_700_000_000, 2_750_000, false, 2),
        1_010,
        persist,
    );
    let mut close = order(0, false, 4_000_000_000_000, 621_000, true, 3);
    close.cloid = cloid(0, 1);
    send(store, "btc-close", close, 1_020, persist);
}

fn fill(
    coin: &str,
    side: &str,
    px: &str,
    sz: &str,
    oid: u64,
    tid: u64,
    c: u128,
    time: u64,
) -> Value {
    json!({"coin": coin, "side": side, "px": px, "sz": sz, "oid": oid, "tid": tid, "cloid": hex(c), "time": time})
}

/// One check as `hl_monitor::check` runs it, on what Hyperliquid shows: what is not Orbit's.
async fn check(
    store: &IndexerStore,
    w: &mut Watch,
    orders: &[Value],
    fills: &Value,
    now_ms: u64,
) -> Vec<crate::hl_monitor::Foreign> {
    let rows = store.executions(Some(MACHINE), 0, u32::MAX).unwrap();
    let sends = module_sends(&rows);
    let block_ms = |b: u64| async move { Some(b * 1000) };
    let coin_of = |a: u32| async move {
        Ok::<String, &'static str>(if a == GOLD {
            "xyz:GOLD".into()
        } else {
            "BTC".into()
        })
    };
    let (claims, unresolved) = resolve_sends(&sends, w, &block_ms, coin_of).await;
    assert!(unresolved.is_empty(), "every send resolves: {unresolved:?}");
    let mut ours = Ours {
        sends: claims,
        ..Ours::default()
    };
    apply_claims(w, &mut ours, orders, fills, WINDOW_MS, now_ms);
    classify(orders, fills, &ours, w.since_ms, WINDOW_MS)
}

/// What Hyperliquid shows at each of two checks: at 1 030 s the BTC buy and close have filled and
/// the gold short rests; at 1 700 s the gold short has filled too, ten minutes after its block.
fn first_view() -> (Vec<Value>, Value) {
    let orders = vec![
        json!({"coin": "xyz:GOLD", "side": "A", "oid": 2, "cloid": hex(cloid(GOLD, 0)), "origSz": "0.0275", "limitPx": "3637.0", "timestamp": 1_012_000}),
    ];
    let fills = json!([
        fill(
            "BTC",
            "B",
            "43959.0",
            "0.00621",
            1,
            11,
            cloid(0, 0),
            1_002_000
        ),
        fill(
            "BTC",
            "A",
            "43900.0",
            "0.00621",
            3,
            13,
            cloid(0, 1),
            1_021_000
        ),
    ]);
    (orders, fills)
}

fn second_view() -> (Vec<Value>, Value) {
    let fills = json!([
        fill(
            "BTC",
            "B",
            "43959.0",
            "0.00621",
            1,
            11,
            cloid(0, 0),
            1_002_000
        ),
        fill(
            "BTC",
            "A",
            "43900.0",
            "0.00621",
            3,
            13,
            cloid(0, 1),
            1_021_000
        ),
        fill(
            "xyz:GOLD",
            "A",
            "3637.0",
            "0.0275",
            2,
            12,
            cloid(GOLD, 0),
            1_650_000
        ),
    ]);
    (vec![], fills)
}

fn watch() -> Watch {
    Watch {
        machine: MACHINE.into(),
        since_ms: 500_000,
        fills_from_ms: 500_000,
        ..Watch::default()
    }
}

#[test]
fn an_executed_core_order_keeps_its_order_block_in_the_ledger() {
    let (_d, store) = store();
    normal_sends(&store, true);
    let rows = store.executions(Some(MACHINE), 0, u32::MAX).unwrap();
    let sends = module_sends(&rows);
    assert_eq!(sends.len(), 3, "every send is found from its stored row");
    let gold = sends.iter().find(|s| s.key == "gold-short").unwrap();
    assert_eq!(
        (gold.asset, gold.is_buy, gold.cloid),
        (GOLD, false, cloid(GOLD, 0))
    );
    assert_eq!(gold.sz_wire, U256::from(2_750_000u64));
    assert_eq!(gold.limit_px_wire, U256::from(363_700_000_000u64));
    // The rest of the stored result is kept.
    let stored: Value = serde_json::from_str(&rows[0].result_json).unwrap();
    assert!(stored["activity_provenance"].is_object());
    assert_eq!(stored["core_order"]["execution"], "enqueued");
    // The order-slot check sees Orbit's own orders too.
    let recorded = crate::tools::perp_order::recorded_cloids(&rows);
    assert!(recorded.contains_key(&cloid(GOLD, 0)));
    assert!(recorded.contains_key(&cloid(0, 1)));
}

/// The rows 0.1.16 writes: no order block, so the check found nothing of Orbit's and every fill
/// of the agent's own orders was foreign (the stop seen on the agents).
#[tokio::test]
async fn without_the_order_block_the_agents_own_fills_read_as_foreign() {
    let (_d, store) = store();
    normal_sends(&store, false);
    let rows = store.executions(Some(MACHINE), 0, u32::MAX).unwrap();
    assert!(module_sends(&rows).is_empty());
    assert!(crate::tools::perp_order::recorded_cloids(&rows).is_empty());
    let mut w = watch();
    let (orders, fills) = first_view();
    assert_eq!(
        check(&store, &mut w, &orders, &fills, 1_030_000)
            .await
            .len(),
        3
    );
}

/// Normal use raises nothing: a fill at once, a resting limit seen open and filled ten minutes
/// later on a HIP-3 market, and a close.
#[tokio::test]
async fn the_agents_own_orders_through_orbit_raise_no_stop() {
    let (_d, store) = store();
    normal_sends(&store, true);
    let mut w = watch();
    let (orders, fills) = first_view();
    let first = check(&store, &mut w, &orders, &fills, 1_030_000).await;
    assert!(first.is_empty(), "first check: {first:?}");
    let (orders, fills) = second_view();
    let second = check(&store, &mut w, &orders, &fills, 1_700_000).await;
    assert!(second.is_empty(), "second check: {second:?}");
}

/// The check still works: a fill of an order Orbit didn't send is foreign.
#[tokio::test]
async fn a_fill_orbit_did_not_send_is_still_foreign() {
    let (_d, store) = store();
    normal_sends(&store, true);
    let mut w = watch();
    let (orders, _) = first_view();
    let fills = json!([
        fill(
            "BTC",
            "B",
            "43959.0",
            "0.00621",
            1,
            11,
            cloid(0, 0),
            1_002_000
        ),
        fill("ETH", "B", "1492.9", "0.1", 99, 19, 0, 1_003_000),
    ]);
    let found = check(&store, &mut w, &orders, &fills, 1_030_000).await;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].oid, Some(99));
}

/// After an upgrade from 0.1.16: the rows have no order block, the backfill restores it from each
/// send's mined CoreWriter log, and the check then knows the resting order and its later fill as
/// Orbit's own.
#[tokio::test]
async fn after_the_upgrade_the_backfill_makes_old_sends_orbits_own_again() {
    use crate::writes::corewriter::{CORE_WRITER, RawAction};
    use alloy::sol_types::SolEvent;
    let (dir, store) = store();
    normal_sends(&store, false);
    let mut close = order(0, false, 4_000_000_000_000, 621_000, true, 3);
    close.cloid = cloid(0, 1);
    let sent = [
        (
            1_000u64,
            order(0, true, 4_400_000_000_000, 621_000, false, 3),
        ),
        (
            1_010,
            order(GOLD, false, 363_700_000_000, 2_750_000, false, 2),
        ),
        (1_020, close),
    ];
    let store = std::sync::Mutex::new(store);
    let fetch = |h: B256| {
        let found = sent
            .iter()
            .find(|(b, _)| B256::left_padding_from(&b.to_be_bytes()) == h);
        let mined = found.map(|(b, o)| {
            let mut data = vec![1u8, 0, 0, 1];
            data.extend(o.abi_encode());
            let log = alloy::rpc::types::Log {
                inner: alloy::primitives::Log {
                    address: CORE_WRITER,
                    data: RawAction {
                        user: safe(),
                        data: data.into(),
                    }
                    .encode_log_data(),
                },
                ..Default::default()
            };
            crate::core_order_backfill::Mined {
                success: true,
                block: Some(*b),
                logs: vec![log],
            }
        });
        async move { mined }
    };
    let out = crate::core_order_backfill::run(
        dir.path(),
        &store,
        MACHINE,
        safe(),
        0,
        crate::core_order_backfill::BUDGET,
        fetch,
    )
    .await;
    assert_eq!(out.filled, 3, "{out:?}");
    let store = store.into_inner().unwrap();
    let mut w = watch();
    let (orders, fills) = first_view();
    let first = check(&store, &mut w, &orders, &fills, 1_030_000).await;
    assert!(
        first.is_empty(),
        "the resting gold short and the BTC fills: {first:?}"
    );
    let (orders, fills) = second_view();
    let second = check(&store, &mut w, &orders, &fills, 1_700_000).await;
    assert!(second.is_empty(), "the gold short's later fill: {second:?}");
    // A fill of an order Orbit didn't send is still foreign after the backfill.
    let mut fills = fills;
    fills
        .as_array_mut()
        .unwrap()
        .push(fill("ETH", "B", "1492.9", "0.1", 99, 19, 0, 1_690_000));
    let third = check(&store, &mut w, &[], &fills, 1_760_000).await;
    assert_eq!(third.len(), 1, "{third:?}");
    assert_eq!(third[0].oid, Some(99));
}
