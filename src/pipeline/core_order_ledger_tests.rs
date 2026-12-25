//! The ledger keeps what Orbit sent to HyperCore, so the Hyperliquid order check and the order-slot
//! check can tell Orbit's own orders from someone else's.
//!
//! The execution row is written before the pipeline knows the Core order block. Without
//! `persist_core_order` the stored row has no `core_order`, `hl_monitor::module_sends` finds no
//! order at all, and every fill of an order the agent placed through Orbit reads as foreign and
//! stops Orbit's Hyperliquid key.

use super::*;
use crate::hl_monitor::{Ours, Watch, apply_claims, classify, module_sends, resolve_sends};
use crate::pipeline::core_perp::CoreLimitOrder;
use crate::writes::corewriter::CoreWriterEvidence;
use alloy::primitives::B256;
use alloy::sol_types::SolValue;
use serde_json::{Value, json};

#[path = "spot_order_record_tests.rs"]
mod spot_order_record_tests;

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
    result.core_order = core_order_block(Some(&evidence), safe(), &result.status);
    assert!(result.core_order.is_some());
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
        // As `hl_monitor::asset_coin`: a spot pair is named from its number.
        Ok::<String, &'static str>(match crate::hl_monitor::spot_coin(a) {
            Some(pair) => pair,
            None if a == GOLD => "xyz:GOLD".into(),
            None => "BTC".into(),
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

/// The bodies of the functions in `pipeline/mod.rs` whose name starts with `name` (the approved
/// path may be split into an outer and an inner function), from signature to closing brace.
fn bodies_of(name: &str) -> String {
    let src = include_str!("mod.rs");
    let mut out = String::new();
    for (start, _) in src.match_indices(&format!("fn {name}")) {
        let end = src[start..].find("\n}\n").expect("its end");
        out.push_str(&src[start..start + end]);
    }
    assert!(!out.is_empty(), "the function is there");
    out
}

/// Every path that sends records the order block: without a review (`execute_with_policy`) and
/// after the owner approved a review (`run_confirmed`). Before 0.1.19 the approved path never did,
/// and every perp order approved through a review read as one Orbit didn't send, which stopped
/// Orbit's Hyperliquid key and held the order's stop-loss.
#[test]
fn every_path_that_sends_records_the_core_order() {
    let approved = bodies_of("run_confirmed");
    assert!(
        approved.contains("run_execute("),
        "the approved path sends here"
    );
    assert!(
        approved.contains("core_order_block(sim.core_writer"),
        "{approved}"
    );
    assert!(approved.contains("persist_core_order("));
    let src = include_str!("mod.rs");
    let live = &src[..src.find("#[cfg(test)]").unwrap_or(src.len())];
    // The only callers of `run_execute` outside tests: the direct path (twice) and the approved one.
    assert_eq!(
        live.matches("run_execute(").count() - 1,
        3,
        "a new path that sends records the block too"
    );
    assert_eq!(live.matches("core_order_block(").count() - 1, 2);
}

/// An order approved through a review (Frontend's lane on 1ba1900: BTC market buy, filled 2 s after
/// its block): recorded as the approved path now records it, its fill is Orbit's and nothing is
/// foreign; the order-slot check sees its id.
#[tokio::test]
async fn an_order_approved_through_a_review_is_orbits_own() {
    let (_d, store) = store();
    send(
        &store,
        "pc_approved",
        order(0, true, 4_700_000_000_000, 100_000, false, 3),
        1_000,
        true,
    );
    let rows = store.executions(Some(MACHINE), 0, u32::MAX).unwrap();
    assert_eq!(module_sends(&rows).len(), 1);
    assert!(crate::tools::perp_order::recorded_cloids(&rows).contains_key(&cloid(0, 0)));
    let mut w = watch();
    let fills = json!([fill(
        "BTC",
        "B",
        "46548.0",
        "0.001",
        700_002,
        900_002,
        cloid(0, 0),
        1_002_000
    )]);
    let foreign = check(&store, &mut w, &[], &fills, 1_030_000).await;
    assert!(foreign.is_empty(), "{foreign:?}");
}

/// An approval or a waiting period reads the acting Safe again before the policy recheck when
/// its reading is old, as the agent's tools do (`ensure_nav_fresh`). Before 0.1.19 it evaluated a
/// fleet-wide limit on the saved reading, refused `nav_stale_safe` whenever the agent's last read
/// was over three poll intervals old, and set the review to failed.
#[test]
fn an_approved_or_waiting_review_reads_the_safe_again_before_its_recheck() {
    let approved = bodies_of("run_confirmed");
    let refresh = approved
        .find("refresh_acting_reading(ctx")
        .expect("the approved path refreshes the acting Safe's reading");
    let resimulation = approved
        .find("let mut sim = simulate(")
        .expect("its re-simulation");
    let recheck = approved
        .find("let mut policy = policy_for(")
        .expect("its recheck");
    assert!(
        refresh < resimulation && resimulation < recheck,
        "read first, then simulate, then the recheck (the tools' order)"
    );
}

/// An approved Hyperliquid move gets the checks a direct one gets, before its last check and its
/// send, and is judged on Hyperliquid after the send is on record.
#[test]
fn an_approved_move_is_checked_and_confirmed_like_a_direct_one() {
    let approved = bodies_of("run_confirmed");
    let at = |what: &str| {
        approved
            .find(what)
            .unwrap_or_else(|| panic!("the approved path has no {what}"))
    };
    let order = [
        at("let mut policy = policy_for("),
        at("core_transfer::gather("),
        at(".renew_claim("),
        at("run_execute("),
        at(
            "record_operation_outcome(\n        &exec_ctx,\n        &machine,\n        &core,\n        &call,\n        match",
        ),
        at("confirm_on_core("),
        at("persist_core_transfer("),
    ];
    assert!(order.is_sorted(), "{order:?}");
}

/// The test the approved path shares with the agent's tools: a reading over three poll intervals
/// old, or one whose value isn't positive, is read again; a recent one isn't.
#[test]
fn an_old_reading_is_read_again_a_recent_one_is_not() {
    let now = 10_000;
    assert!(crate::tools::snapshot_needs_refresh(
        now - 181,
        now,
        60,
        "1000.0"
    ));
    assert!(!crate::tools::snapshot_needs_refresh(
        now - 179,
        now,
        60,
        "1000.0"
    ));
    assert!(crate::tools::snapshot_needs_refresh(now - 10, now, 60, "0"));
}
