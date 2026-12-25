//! What the event sync does when a connection refuses one small log range, and how it remembers that it is stuck.
//!
//! - A range refusal at the smallest range is asked of EVERY configured
//!   endpoint on its own. The hedged provider takes the first answer, and a
//!   -32602 is an answer to it, so a second endpoint that has the blocks was
//!   never asked.
//! - If none answers, the same range is asked again after a short wait, but
//!   only within [`STUCK_RETRY_BUDGET`], and only on the first run that meets
//!   it: a range already recorded as stuck is asked once per run, then the run
//!   gives up at once.
//! - Giving up records the range, the reason and since when
//!   ([`StuckRange`]), so `health_check` and the portfolio can say so. The
//!   record clears itself as soon as the checkpoint moves past it.

use std::sync::Mutex;

use alloy::{
    providers::Provider,
    rpc::types::{Filter, Log},
};
use serde::{Deserialize, Serialize};

use crate::{chain::RootProvider, indexer::IndexerStore};

/// The opening words of a sync that gave up on a range every connection
/// refused, so a caller can tell it from any other failed sync.
pub const SYNC_STUCK: &str = "past activity is stuck";

/// How long one run may keep asking for a refused range before it gives up:
/// the per-Safe poll limit (`poller::MACHINE_POLL_TIMEOUT_S`, 45 s) minus one
/// chain request's own limit (makinax `http_client`, 30 s), so a poll that
/// gives up still has one full request's time for the live balances.
pub const STUCK_RETRY_BUDGET: std::time::Duration = std::time::Duration::from_secs(
    crate::portfolio::poller::MACHINE_POLL_TIMEOUT_S - CHAIN_REQUEST_TIMEOUT_S,
);

/// makinax's per-request limit on every chain read (`chain::http_client`).
const CHAIN_REQUEST_TIMEOUT_S: u64 = 30;

/// A log range every configured connection refused, as last recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StuckRange {
    /// First block of the refused range: the first block not yet read.
    pub from: u64,
    pub to: u64,
    /// The connection's own words, with no endpoint address.
    pub reason: String,
    /// When this range was first refused by every connection.
    pub since_unix: i64,
    /// When it was last asked.
    pub last_unix: i64,
    /// The time of the last block that WAS read (`from - 1`), when known: how
    /// old the activity record is.
    #[serde(default)]
    pub read_up_to_unix: Option<i64>,
    /// How many connections were asked.
    pub endpoints: usize,
}

pub(crate) fn key(machine: &str) -> String {
    format!("log_sync_stuck:{machine}")
}

/// Whether a getLogs error says the RANGE is the problem: makinax's shared
/// classification (`ext::is_range_error`), which already reads "invalid
/// block range" as one, and never a rate limit.
pub fn is_range_refusal(error: &str) -> bool {
    makinax::ext::is_range_error(error)
}

/// The stuck range recorded for `machine`, while it is still where the sync
/// stands (its checkpoint + 1). A record the checkpoint has moved past, or one
/// left from before an index reset, is not current.
pub fn current(store: &IndexerStore, machine: &str) -> Option<StuckRange> {
    let raw = store.get_flag(&key(machine)).ok().flatten()?;
    let rec: StuckRange = serde_json::from_str(&raw).ok()?;
    let at = store.checkpoint(machine).ok().flatten()?;
    (at.checked_add(1) == Some(rec.from)).then_some(rec)
}

/// Record that every connection refused `[from, to]`. A range already
/// recorded keeps its `since_unix` and its known block time.
pub fn record(store: &IndexerStore, machine: &str, mut rec: StuckRange) -> crate::Result<()> {
    if let Some(old) = store
        .get_flag(&key(machine))
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<StuckRange>(&raw).ok())
        .filter(|old| old.from == rec.from)
    {
        rec.since_unix = old.since_unix.min(rec.since_unix);
        rec.read_up_to_unix = rec.read_up_to_unix.or(old.read_up_to_unix);
    }
    let raw = serde_json::to_string(&rec)
        .map_err(|e| crate::Error::Rpc(format!("stuck range record: {e}")))?;
    store.set_flag(&key(machine), &raw)
}

/// Forget a stuck range (the sync moved past it). `runtime_flags` has no
/// delete, so an empty value is "none".
pub fn clear(store: &IndexerStore, machine: &str) -> crate::Result<()> {
    if store
        .get_flag(&key(machine))
        .ok()
        .flatten()
        .is_some_and(|v| !v.is_empty())
    {
        store.set_flag(&key(machine), "")?;
    }
    Ok(())
}

/// Whether a run already knows `from` as stuck (from an earlier run).
pub fn known_stuck_at(store: &Mutex<IndexerStore>, machine: &str, from: u64) -> bool {
    current(&store.lock().unwrap(), machine).is_some_and(|r| r.from == from)
}

/// One provider per configured endpoint, so a refused range can be asked of
/// each on its own. Empty with one endpoint or none: the hedged provider IS
/// that endpoint. An endpoint that does not parse is skipped (the hedged
/// provider was built from the same list, so it cannot happen in practice).
pub fn single_endpoint_providers(urls: &[String]) -> Vec<RootProvider> {
    if urls.len() < 2 {
        return Vec::new();
    }
    urls.iter()
        .filter_map(|u| {
            crate::chain::provider_from_endpoints(std::slice::from_ref(u), "rpc_urls").ok()
        })
        .collect()
}

/// Ask each endpoint, in the configured order, for `filter`; the first answer
/// wins. `None` when every one refused (or there are none).
pub async fn ask_each(endpoints: &[RootProvider], filter: &Filter) -> Option<Vec<Log>> {
    for (i, p) in endpoints.iter().enumerate() {
        match p.get_logs(filter).await {
            Ok(logs) => return Some(logs),
            Err(e) => tracing::info!(
                endpoint = i,
                error = %crate::redact::url(&e.to_string()),
                "get_logs refused by this endpoint too"
            ),
        }
    }
    None
}

/// The error a sync returns when it gives up on a stuck range.
pub fn stuck_error(rec: &StuckRange) -> crate::Error {
    crate::Error::Rpc(format!(
        "{SYNC_STUCK}: get_logs [{}, {}] was refused by every configured connection ({}): {}",
        rec.from, rec.to, rec.endpoints, rec.reason
    ))
}

/// Whether a sync error is a give-up on a stuck range.
pub fn is_stuck_error(e: &crate::Error) -> bool {
    e.to_string().contains(SYNC_STUCK)
}
