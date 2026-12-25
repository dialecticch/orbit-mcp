//! Orders an earlier Orbit sent through the Safe, recognised again after an upgrade.
//!
//! Before 0.1.18 the execution row of a HyperCore order never got its order block (`core_order`),
//! so the Hyperliquid order check (`hl_monitor::module_sends`) finds no claim for it, and an order
//! that was still resting or filling at the upgrade reads as one Orbit didn't send. The block is
//! rebuilt here from what was mined: the transaction's CoreWriter `RawAction` log holds exactly the
//! bytes the Safe sent (client id, market, side, size and price in wire form).
//!
//! It runs in the Hyperliquid watch task, before a Safe's order check: it never delays startup or a
//! tool answer, and it can delay that Safe's first check after a start by up to [`BUDGET`]. A row
//! stored without a block number takes the receipt's (still the receipt of the row's own hash). One pass reads at most [`MAX_RECEIPTS_PER_START`] receipts and stops after
//! [`BUDGET`]; what is left is read at the watch's next cycle (a minute later), and once nothing is
//! left it doesn't run again in this process. A receipt that can't be read is tried again at the
//! next start, at most [`MAX_ATTEMPTS`] times in all. In the ledger it writes nothing but the
//! `core_order` field of rows that record no order; its own progress is kept in
//! `hyperliquid/core-order-backfill-v3-<safe>.json`. The v2 name (0.1.19) made it run once more
//! after the upgrade: before 0.1.19 an order approved through a review got no block either, and a
//! Safe whose backfill had finished never read those rows. The v3 name (0.1.20) does so again:
//! before 0.1.19 a spot order (HYPE bought or sold) got a block without its order. An alert that is
//! already open is not touched by this; only its owner answers it.

use crate::indexer::IndexerStore;
use crate::indexer::store::ExecutionRow;
use alloy::primitives::{Address, B256};
use alloy::rpc::types::Log;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// At most this many receipts are read in one pass (each is one RPC call).
pub const MAX_RECEIPTS_PER_START: usize = 200;
/// A receipt that can't be read is tried again at later starts, at most this many times in all.
pub const MAX_ATTEMPTS: u8 = 3;
/// One Safe's backfill stops after this long; what is left waits for the next start.
pub const BUDGET: Duration = Duration::from_secs(60);

/// What the chain says about one sent transaction.
#[derive(Debug, Clone)]
pub struct Mined {
    pub success: bool,
    pub block: Option<u64>,
    pub logs: Vec<Log>,
}

/// The backfill's own record for one Safe.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marker {
    /// Nothing is left to read: later starts do nothing.
    pub done: bool,
    /// Rows whose receipt could not be read, with how many times it was tried.
    #[serde(default)]
    pub attempts: BTreeMap<String, u8>,
    /// Rows read and settled without an order block (not a Core order, or not one order of this
    /// Safe's): never read again.
    #[serde(default)]
    pub settled: BTreeSet<String>,
}

/// What one run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    pub filled: usize,
    pub settled: usize,
    pub unreadable: usize,
    /// Rows past the per-pass cap or the time budget: read at the next pass.
    pub left: usize,
    /// R1: sends in the window whose outcome isn't known yet. While any is, the backfill isn't
    /// done: one that settles success later gets its block at a later pass.
    pub waiting: usize,
}

fn marker_path(state: &Path, safe: Address) -> PathBuf {
    state
        .join("hyperliquid")
        .join(format!("core-order-backfill-v3-{safe:x}.json"))
}

pub fn load_marker(state: &Path, safe: Address) -> Marker {
    std::fs::read(marker_path(state, safe))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_marker(state: &Path, safe: Address, marker: &Marker) {
    let path = marker_path(state, safe);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_vec(marker) {
        let _ = std::fs::write(path, text);
    }
}

/// The order block for a mined send: the same block a new send stores, built from the receipt's
/// CoreWriter logs. `None` unless they hold exactly one complete order from this Safe (the rule a
/// new send follows). An order without a client id (cloid 0) gets none either: Orbit's own orders
/// always carry one, and a claim on cloid 0 could match an order the owner placed by hand.
pub fn block_from_logs(logs: &[Log], safe: Address) -> Option<Value> {
    let evidence = crate::writes::corewriter::capture(logs, safe);
    let block = crate::pipeline::core_perp::enqueued_block(Some(&evidence), safe);
    let zero = format!("{:#034x}", 0u128);
    block["order"]["cloid"]
        .as_str()
        .is_some_and(|c| c != zero)
        .then_some(block)
}

/// No order is recorded yet: there is no block, or (0.1.18, for a spot order) a block
/// that says an order was sent but not which one.
fn lacks_order(stored: &Value) -> bool {
    match stored.get("core_order") {
        None | Some(Value::Null) => true,
        Some(block) => {
            block["execution"] == "enqueued" && block.get("order").is_none_or(Value::is_null)
        }
    }
}

/// Rows that may need the block: succeeded, have a transaction, and record no order yet.
fn needs_block(row: &ExecutionRow) -> bool {
    row.status == "success"
        && row.tx_hash.is_some()
        && serde_json::from_str::<Value>(&row.result_json).is_ok_and(|v| lacks_order(&v))
}

/// Write the block into the row's stored result, and nothing else. A row that records its order
/// by now is left alone.
fn write_block(store: &Mutex<IndexerStore>, key: &str, block: Value) -> bool {
    let Ok(store) = store.lock() else {
        return false;
    };
    let Ok(Some(row)) = store.get_execution(key) else {
        return false;
    };
    let Ok(mut stored) = serde_json::from_str::<Value>(&row.result_json) else {
        return false;
    };
    if !lacks_order(&stored) {
        return false;
    }
    stored["core_order"] = block;
    serde_json::to_string(&stored)
        .ok()
        .is_some_and(|text| store.set_execution_result_json(key, &text).is_ok())
}

/// One Safe's backfill, for the rows the order check reads (from `since_unix`). `fetch` reads one
/// receipt; `None` means it could not be read.
pub async fn run<F, Fut>(
    state: &Path,
    store: &Mutex<IndexerStore>,
    machine: &str,
    safe: Address,
    since_unix: i64,
    budget: Duration,
    fetch: F,
) -> Outcome
where
    F: Fn(B256) -> Fut,
    Fut: std::future::Future<Output = Option<Mined>>,
{
    let mut out = Outcome::default();
    let mut marker = load_marker(state, safe);
    if marker.done {
        return out;
    }
    let rows = match store
        .lock()
        .map(|s| s.executions(Some(machine), since_unix, u32::MAX))
    {
        Ok(Ok(rows)) => rows,
        // Not read: nothing is decided, the next start tries again.
        _ => return out,
    };
    out.waiting = rows
        .iter()
        .filter(|r| crate::broadcast_outcome::is_unresolved_exec_status(&r.status))
        .count();
    let todo: Vec<&ExecutionRow> = rows
        .iter()
        .filter(|r| needs_block(r))
        .filter(|r| !marker.settled.contains(&r.idempotency_key))
        .filter(|r| {
            marker
                .attempts
                .get(&r.idempotency_key)
                .copied()
                .unwrap_or(0)
                < MAX_ATTEMPTS
        })
        .collect();
    let started = Instant::now();
    for (i, row) in todo.iter().enumerate() {
        if i >= MAX_RECEIPTS_PER_START || started.elapsed() >= budget {
            out.left += 1;
            continue;
        }
        let key = row.idempotency_key.clone();
        let Some(hash) = row.tx_hash.as_deref().and_then(|h| h.parse::<B256>().ok()) else {
            marker.settled.insert(key);
            out.settled += 1;
            continue;
        };
        match fetch(hash).await {
            None => {
                *marker.attempts.entry(key).or_default() += 1;
                out.unreadable += 1;
            }
            Some(mined) => {
                let same = mined.success && (row.block.is_none() || mined.block == row.block);
                let block = same.then(|| block_from_logs(&mined.logs, safe)).flatten();
                match block.is_some_and(|b| write_block(store, &key, b)) {
                    true => {
                        marker.attempts.remove(&key);
                        out.filled += 1;
                    }
                    false => {
                        marker.attempts.remove(&key);
                        marker.settled.insert(key);
                        out.settled += 1;
                    }
                }
            }
        }
    }
    marker.done =
        out.left == 0 && out.waiting == 0 && marker.attempts.values().all(|n| *n >= MAX_ATTEMPTS);
    save_marker(state, safe, &marker);
    if out.filled + out.settled + out.unreadable + out.left > 0 {
        tracing::info!(
            filled = out.filled,
            settled = out.settled,
            unreadable = out.unreadable,
            left = out.left,
            "Hyperliquid orders sent before this version: order blocks restored in the ledger"
        );
    }
    out
}

#[cfg(test)]
#[path = "core_order_backfill_tests.rs"]
mod tests;
