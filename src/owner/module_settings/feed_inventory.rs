//! Read-only feed enumeration. Indexed rows are candidates, never proof of
//! completeness. Proof requires a deployment-bounded scan and pinned getters.
// Used only by this file's `#[cfg(test)]` submodules via `use super::*`.
use super::*;
#[allow(unused_imports)]
use crate::chain::ProvidersExt as _;
use crate::migrate::export::{ModuleEvent, fold_events};
use alloy::{
    rpc::types::{Filter, Log},
    sol_types::SolEvent,
};

const MAX_ROWS: usize = 8192;
const MAX_LOGS: usize = 10_000;

/// Preserve custom indexed entries as candidates even when a full history
/// cannot be established. The caller always checks their current getters.
pub(super) fn candidates(ctx: &PipelineCtx, machine: &str) -> Vec<Address> {
    ctx.indexer
        .lock()
        .ok()
        .and_then(|s| s.feed_registered_tokens(machine).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|s| s.parse::<Address>().ok())
        .filter(|a| !a.is_zero())
        .collect()
}

pub(crate) struct Inventory {
    pub tokens: Vec<Address>,
    start: u64,
    block: u64,
    block_hash: Option<B256>,
    code_hash: Option<B256>,
    routes: BTreeMap<Address, FeedRoute>,
    complete: bool,
    note: std::borrow::Cow<'static, str>,
}
impl Inventory {
    fn partial(
        tokens: Vec<Address>,
        block: u64,
        note: impl Into<std::borrow::Cow<'static, str>>,
    ) -> Self {
        Self {
            tokens,
            start: 0,
            block,
            block_hash: None,
            code_hash: None,
            routes: BTreeMap::new(),
            complete: false,
            note: note.into(),
        }
    }
    pub async fn verdict(
        &self,
        provider: &RootProvider,
        module_code_hash: B256,
        feeds: &BTreeMap<Address, FeedRoute>,
    ) -> (bool, String) {
        let matched = self.complete
            && self.code_hash == Some(module_code_hash)
            && feeds
                .iter()
                .all(|(token, r)| !r.registered || self.routes.get(token) == Some(r))
            && self
                .routes
                .iter()
                .all(|(token, r)| feeds.get(token) == Some(r));
        let anchored = if matched {
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                block_hash(provider, self.block),
            )
            .await
            .ok()
            .and_then(std::result::Result::ok)
                == self.block_hash
        } else {
            false
        };
        if anchored {
            (
                true,
                format!(
                    "Complete active-feed inventory: deployment block {} through {}, with current routes verified at that block. Bridge entries remain candidate-based.",
                    self.start, self.block
                ),
            )
        } else {
            (
                false,
                format!(
                    "Known active feeds only: {}. Bridge entries remain candidate-based.",
                    if self.complete {
                        "event history and current getters or block identity differ"
                    } else {
                        &self.note
                    }
                ),
            )
        }
    }
}
async fn block_hash(provider: &RootProvider, block: u64) -> Result<B256> {
    provider
        .get_block_by_number(block.into())
        .await
        .map_err(|_| "block identity unavailable")?
        .map(|b| b.header.hash)
        .filter(|h| *h != B256::ZERO)
        .ok_or_else(|| "block identity unavailable".into())
}

/// The longest one search of the event history may take.
pub(super) const LIMIT: std::time::Duration = std::time::Duration::from_secs(15);

pub(super) async fn inspect(
    ctx: &PipelineCtx,
    machine: &str,
    block: u64,
    limit: std::time::Duration,
) -> Inventory {
    let tokens = candidates(ctx, machine);
    match tokio::time::timeout(limit.min(LIMIT), scan(ctx, machine, block, tokens.clone())).await {
        Ok(Ok(found)) => found,
        Ok(Err(note)) => Inventory::partial(tokens, block, note.sentence),
        Err(_) => Inventory::partial(
            tokens,
            block,
            "full deployment history could not be verified within the read limit",
        ),
    }
}

// Old index checkpoints and rows are machine-only and do not prove a full
// deployment range. Validate any available feed rows, but never use a cursor
// as the start of an authoritative scan (a partial index cannot certify it).
fn index_valid(ctx: &PipelineCtx, machine: &str) -> bool {
    let Some(cfg) = ctx.settings.machines.get(machine) else {
        return false;
    };
    let Ok(store) = ctx.indexer.lock() else {
        return false;
    };
    let Ok(rows) = store.events_between(machine, 0, u64::MAX, MAX_ROWS + 1) else {
        return false;
    };
    if rows.len() > MAX_ROWS {
        return false;
    }
    rows.into_iter()
        .filter(|r| matches!(r.kind.as_str(), "FeedRouteRegistered" | "FeedRouteCleared"))
        .all(|r| {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&r.payload_json) else {
                return false;
            };
            let address = |key: &str| v[key].as_str().and_then(|s| s.parse::<Address>().ok());
            let token = address("token");
            token.is_some_and(|a| !a.is_zero())
                && (r.kind == "FeedRouteCleared"
                    || (address("feed1").is_some_and(|a| !a.is_zero())
                        && address("feed2").is_some()))
                && v["activity_chain"]
                    .as_str()
                    .is_none_or(|chain| chain == cfg.chain)
                && address("activity_safe_address").is_none_or(|safe| safe == cfg.safe)
        })
}

async fn scan(
    ctx: &PipelineCtx,
    machine: &str,
    block: u64,
    mut tokens: Vec<Address>,
) -> Result<Inventory> {
    let cfg = ctx.cfg(machine).map_err(|_| "Wallet scope unavailable")?;
    let chain_id = crate::chain::chain_id_for(&cfg.chain).ok_or("chain identity unavailable")?;
    let p = ctx
        .providers
        .get(&cfg.chain)
        .map_err(|_| "RPC unavailable")?;
    if crate::chain::read_cache::chain_id(&p)
        .await
        .map_err(|_| "chain identity unavailable")?
        != chain_id
    {
        return Err("RPC chain differs from the configured wallet".into());
    }
    // The resolver's legacy key is machine-only. A qualified key prevents
    // discovery reuse when the same named Safe changes chain or module.
    let key = format!("owner-feed:{machine}:{chain_id}:{:x}", cfg.module);
    // Each configured endpoint is searched on its own, and a failed search is
    // not repeated on every read (#256).
    let endpoints = ctx
        .settings
        .rpc_urls
        .get(&cfg.chain)
        .map(|e| e.list())
        .unwrap_or_default();
    let start = crate::indexer::event_sync::resolve_scan_start_backed_off(
        p,
        &endpoints,
        cfg.module,
        &key,
        cfg.deploy_block,
        &ctx.indexer,
    )
    .await
    .map_err(|_| "deployment boundary unavailable")?
    .block;
    if start > block {
        return Err("deployment boundary is after the inspected block".into());
    }
    let code = p
        .get_code_at(cfg.module)
        .block_id(start.into())
        .await
        .map_err(|_| "deployment code unavailable")?;
    if code.is_empty() {
        return Err("deployment boundary has no module code".into());
    }
    if start > 0
        && !p
            .get_code_at(cfg.module)
            .block_id((start - 1).into())
            .await
            .map_err(|_| "deployment boundary cannot be verified")?
            .is_empty()
    {
        return Err("configured deployment boundary omits earlier module history".into());
    }
    let anchor = block_hash(p, block).await?;
    let code = p
        .get_code_at(cfg.module)
        .block_id(block.into())
        .await
        .map_err(|_| "current module code unavailable")?;
    if code.is_empty() {
        return Err("current module has no code".into());
    }
    // Settled history already read is not read again (see `FeedHistory`); only later blocks are.
    let started = std::time::Instant::now();
    let configured = ctx.providers.endpoints(&cfg.chain).unwrap_or_default();
    let ids: Vec<B256> = configured
        .iter()
        .map(|u| crate::tools::finalize_setup::endpoint_set_id(std::slice::from_ref(u)))
        .collect();
    // Same rule as every settled read (`finalize_setup::settled_vote`): only endpoints that name a settled
    // block vote, two or more must agree, and one alone counts only when it is the user's own connection.
    let vote = crate::tools::finalize_setup::settled_vote(p, configured).await;
    // With one endpoint or none listed, the provider itself is the reader.
    let single = [crate::tools::finalize_setup::endpoint_set_id(configured)];
    let ids: &[B256] = if configured.len() <= 1 { &single } else { &ids };
    let answering = vote.voters.clone();
    let ceiling = vote.block.map(|c| c.min(block));
    // The reader: every endpoint when all voted; otherwise only the voters,
    // so no kept page is answered by an endpoint that did not vote.
    let narrowed =
        if configured.len() > 1 && ceiling.is_some() && answering.len() < configured.len() {
            let urls: Vec<String> = answering.iter().map(|i| configured[*i].clone()).collect();
            crate::chain::provider_from_endpoints(&urls, "feed history").ok()
        } else {
            None
        };
    let all_voted = answering.len() == configured.len().max(1);
    let (reader, vouchers, ceiling) = match &narrowed {
        Some(n) => (
            n,
            answering.iter().map(|i| ids[*i]).collect::<Vec<_>>(),
            ceiling,
        ),
        None if all_voted && ceiling.is_some() => (p, ids.to_vec(), ceiling),
        None => (p, Vec::new(), None),
    };
    let scope = FeedHistory {
        chain_id,
        module: cfg.module,
        start,
        endpoints: Vec::new(),
        covered_to: start,
        events: Vec::new(),
    };
    let state = ctx.settings.state_dir();
    let resumed = saved_history(&state, &scope, ids).filter(|h| h.covered_to <= block);
    let (from, prior) = match &resumed {
        Some(h) => (h.covered_to + 1, h.module_events()),
        None => (start, Vec::new()),
    };
    tracing::debug!(
        target: "orbit::feed_history",
        endpoints = configured.len(),
        named_settled = answering.len(),
        ceiling = ?ceiling,
        block,
        start,
        resumed_to = ?resumed.as_ref().map(|h| h.covered_to),
        settled_read_ms = started.elapsed().as_millis() as u64,
        "feed history read"
    );
    let mut credited = resumed
        .as_ref()
        .map(|h| h.endpoints.clone())
        .unwrap_or_default();
    for v in &vouchers {
        if !credited.contains(v) {
            credited.push(*v);
        }
    }
    credited.sort();
    let mut keep = |to: u64, events: &[ModuleEvent]| {
        // Each settled page is kept as it is read, in memory and on disk, so
        // progress counts even when the read stops at its time limit.
        let why_not = if vouchers.is_empty() {
            Some("no endpoint named its settled block")
        } else if !ceiling.is_some_and(|c| to <= c) {
            Some("page above the settled block")
        } else {
            None
        };
        let Some(events) = kept(events).filter(|_| why_not.is_none()) else {
            tracing::debug!(target: "orbit::feed_history", to, reason = why_not, "page not kept");
            return;
        };
        let h = FeedHistory {
            endpoints: credited.clone(),
            covered_to: to,
            events,
            ..scope.clone()
        };
        let written = serde_json::to_vec(&h)
            .map_err(|_| "unencodable".to_string())
            .and_then(|bytes| crate::watchdog_config::save(&history_path(&state, h.key()), &bytes));
        tracing::debug!(
            target: "orbit::feed_history",
            to,
            written = ?written,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "page kept"
        );
        feed_history().insert(h.memory_key(), h);
    };
    let events = scan_feed_events(
        reader,
        cfg.module,
        from,
        block,
        ctx.settings.mcp.event_chunk_size,
        prior,
        ceiling.filter(|_| !vouchers.is_empty()),
        &mut keep,
    )
    .await?;
    tracing::debug!(
        target: "orbit::feed_history",
        elapsed_ms = started.elapsed().as_millis() as u64,
        "feed history read finished"
    );
    let folded = fold_events(&events);
    let mut routes = BTreeMap::new();
    for event in &events {
        match event {
            ModuleEvent::FeedRouteRegistered {
                token,
                feed1,
                feed2,
            } => {
                routes.insert(
                    *token,
                    FeedRoute {
                        registered: true,
                        first: *feed1,
                        second: *feed2,
                    },
                );
            }
            ModuleEvent::FeedRouteCleared { token } => {
                routes.remove(token);
            }
            _ => unreachable!(),
        }
    }
    tokens.extend(folded.feed_tokens);
    // Cleared entries must also be getter-checked: replaying a clear is not
    // proof that the current route is absent.
    tokens.extend(events.iter().filter_map(|e| match e {
        ModuleEvent::FeedRouteRegistered { token, .. }
        | ModuleEvent::FeedRouteCleared { token } => Some(*token),
        _ => None,
    }));
    tokens.sort();
    tokens.dedup();
    if tokens.len() > MAX_ITEMS {
        return Err("active feed inventory exceeds the bounded read limit".into());
    }
    Ok(Inventory {
        tokens,
        start,
        block,
        block_hash: Some(anchor),
        code_hash: Some(keccak256(code)),
        routes,
        complete: index_valid(ctx, machine),
        note: "indexed feed records are invalid or cannot be fully checked".into(),
    })
}

/// One feed-route event, as kept in [`FeedHistory`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum KeptEvent {
    Registered {
        token: Address,
        feed1: Address,
        feed2: Address,
    },
    Cleared {
        token: Address,
    },
}

/// The module's feed-route events already read from its deployment block through `covered_to`,
/// by the endpoints in `endpoints` (each one's [`endpoint_set_id`] of itself).
///
/// A page is kept only when it ends at or below the settled ceiling of the endpoints that could
/// answer it; blocks above the ceiling are read again, and pages are reused only while every
/// endpoint that read them is still configured. Getters are still checked live.
///
/// [`endpoint_set_id`]: crate::tools::finalize_setup::endpoint_set_id
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct FeedHistory {
    chain_id: u64,
    module: Address,
    start: u64,
    endpoints: Vec<B256>,
    covered_to: u64,
    events: Vec<KeptEvent>,
}

impl FeedHistory {
    fn key(&self) -> B256 {
        history_key(self.chain_id, self.module, self.start)
    }
    fn memory_key(&self) -> B256 {
        let mut bytes = self.key().to_vec();
        for e in &self.endpoints {
            bytes.extend_from_slice(e.as_slice());
        }
        keccak256(bytes)
    }
    fn module_events(&self) -> Vec<ModuleEvent> {
        self.events
            .iter()
            .map(|e| match *e {
                KeptEvent::Registered {
                    token,
                    feed1,
                    feed2,
                } => ModuleEvent::FeedRouteRegistered {
                    token,
                    feed1,
                    feed2,
                },
                KeptEvent::Cleared { token } => ModuleEvent::FeedRouteCleared { token },
            })
            .collect()
    }
}

fn kept(events: &[ModuleEvent]) -> Option<Vec<KeptEvent>> {
    events
        .iter()
        .map(|e| match *e {
            ModuleEvent::FeedRouteRegistered {
                token,
                feed1,
                feed2,
            } => Some(KeptEvent::Registered {
                token,
                feed1,
                feed2,
            }),
            ModuleEvent::FeedRouteCleared { token } => Some(KeptEvent::Cleared { token }),
            _ => None,
        })
        .collect()
}

static FEED_HISTORY: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<B256, FeedHistory>>,
> = std::sync::LazyLock::new(Default::default);

fn feed_history() -> std::sync::MutexGuard<'static, std::collections::HashMap<B256, FeedHistory>> {
    FEED_HISTORY.lock().unwrap_or_else(|p| p.into_inner())
}

/// Test-only: forget this process's kept feed history for one module and
/// endpoint set (a new process).
#[cfg(test)]
pub(crate) fn forget_history_in_memory(module: Address) {
    feed_history().retain(|_, h| h.module != module);
}

fn history_key(chain_id: u64, module: Address, start: u64) -> B256 {
    keccak256(format!("{chain_id}:{module:#x}:{start}").as_bytes())
}

fn history_path(state: &std::path::Path, key: B256) -> std::path::PathBuf {
    state.join("feed-history").join(format!("{key:x}.json"))
}

/// The kept history for this scope, from this process or from disk, when
/// every endpoint that read it is among `configured`. A file that is not a
/// regular file, does not parse, or names another scope is ignored.
fn saved_history(
    state: &std::path::Path,
    want: &FeedHistory,
    configured: &[B256],
) -> Option<FeedHistory> {
    let key = want.key();
    let same = |h: &FeedHistory| {
        (h.chain_id, h.module, h.start) == (want.chain_id, want.module, want.start)
            && h.covered_to >= h.start
            && !h.endpoints.is_empty()
            && h.endpoints.iter().all(|e| configured.contains(e))
    };
    // In memory, one entry per reading endpoint set: another configuration
    // in this process never overwrites this one's progress.
    let remembered = feed_history()
        .values()
        .filter(|h| same(h))
        .max_by_key(|h| h.covered_to)
        .cloned();
    // The file is read on every read too and the newest of the two wins, so progress kept by another
    // read or process on this state folder is never ignored.
    let path = history_path(state, key);
    let regular =
        std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink());
    let on_disk = regular
        .then(|| std::fs::read(&path).ok())
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<FeedHistory>(&bytes).ok())
        .filter(|h| same(h));
    let (source, newest) = match (remembered, on_disk) {
        (Some(m), Some(d)) if d.covered_to > m.covered_to => ("disk", Some(d)),
        (Some(m), _) => ("memory", Some(m)),
        (None, Some(d)) => ("disk", Some(d)),
        (None, None) => ("none", None),
    };
    tracing::debug!(
        target: "orbit::feed_history",
        source,
        covered_to = ?newest.as_ref().map(|h| h.covered_to),
        "kept history looked up"
    );
    newest
}

/// Same adaptive range-halving discipline as migrate::export::scan_module_events,
/// but completeness additionally requires strict event/identity validation and
/// a fixed target block. No migration state, checkpoints or transactions.
///
/// `events` are those already read before `start`; `keep` is told the events through each page's last block.
async fn scan_feed_events(
    p: &RootProvider,
    module: Address,
    start: u64,
    head: u64,
    chunk: u64,
    mut events: Vec<ModuleEvent>,
    split_at: Option<u64>,
    keep: &mut impl FnMut(u64, &[ModuleEvent]),
) -> Result<Vec<ModuleEvent>> {
    let mut from = start;
    let mut chunk = chunk.clamp(10, 10_000);
    let mut asked_again = false;
    let mut seen = BTreeSet::new();
    let mut ranges = 0;
    while from <= head {
        ranges += 1;
        if ranges > 512 {
            return Err("deployment history exceeds the bounded scan limit".into());
        }
        let to = from.saturating_add(chunk - 1).min(head);
        let filter = Filter::new()
            .address(module)
            .from_block(from)
            .to_block(to)
            .event_signature(vec![
                IMakinaXModule::FeedRouteRegistered::SIGNATURE_HASH,
                IMakinaXModule::FeedRouteCleared::SIGNATURE_HASH,
            ]);
        let answer = p.get_logs(&filter).await;
        // "slow down" says nothing about the range: the same page is asked once more (after the
        // provider's own wait, within the read budget) before the halving rule applies.
        if let Err(e) = &answer
            && !asked_again
            && crate::tools::finalize_setup::logs_rate_limited(e)
        {
            let wait = crate::watchdog_runtime::provider_retry_hint(e);
            if wait.is_none_or(|w| w <= crate::tools::finalize_setup::SETTLED_READ_BUDGET) {
                asked_again = true;
                if let Some(w) = wait {
                    tokio::time::sleep(w).await;
                }
                continue;
            }
        }
        asked_again = false;
        let mut logs = match answer {
            Ok(logs) if logs.len() < MAX_LOGS => logs,
            _ if chunk > 10 => {
                chunk = (chunk / 2).max(10);
                continue;
            }
            _ => return Err("feed event range is unavailable or truncated".into()),
        };
        logs.sort_by_key(|l| (l.block_number, l.log_index));
        // A page straddling the settled block `c` keeps its settled part (events at or below `c`),
        // so only the tail is read again.
        let straddle = split_at.filter(|c| from <= *c && *c < to);
        let mut settled_len = events.len();
        for log in logs {
            let event = decode(&log, module, from, to)?;
            if straddle.is_some_and(|c| log.block_number.is_some_and(|b| b <= c)) {
                settled_len = events.len() + 1;
            }
            if !seen.insert((log.block_number, log.log_index)) {
                return Err("duplicate feed event identity".into());
            }
            events.push(event);
            if events.len() > MAX_ROWS {
                return Err("feed history exceeds the bounded event limit".into());
            }
        }
        match straddle {
            Some(c) => keep(c, &events[..settled_len]),
            None => keep(to, &events),
        }
        if to == head {
            break;
        }
        from = to + 1;
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    Ok(events)
}
fn decode(log: &Log, module: Address, from: u64, to: u64) -> Result<ModuleEvent> {
    if log.removed
        || log.address() != module
        || !log.block_number.is_some_and(|b| b >= from && b <= to)
        || log.log_index.is_none()
        || log.transaction_hash.is_none_or(|h| h == B256::ZERO)
        || log.block_hash.is_none_or(|h| h == B256::ZERO)
    {
        return Err("feed event identity is missing or outside the requested scope".into());
    }
    if log.topic0() == Some(&IMakinaXModule::FeedRouteRegistered::SIGNATURE_HASH) {
        let e = log
            .log_decode::<IMakinaXModule::FeedRouteRegistered>()
            .map_err(|_| "feed registration event is corrupt")?
            .inner
            .data;
        if e.token.is_zero() || e.feed1.is_zero() {
            return Err("feed registration event has zero identity".into());
        }
        Ok(ModuleEvent::FeedRouteRegistered {
            token: e.token,
            feed1: e.feed1,
            feed2: e.feed2,
        })
    } else if log.topic0() == Some(&IMakinaXModule::FeedRouteCleared::SIGNATURE_HASH) {
        let e = log
            .log_decode::<IMakinaXModule::FeedRouteCleared>()
            .map_err(|_| "feed clear event is corrupt")?
            .inner
            .data;
        if e.token.is_zero() {
            return Err("feed clear event has zero token".into());
        }
        Ok(ModuleEvent::FeedRouteCleared { token: e.token })
    } else {
        Err("RPC returned an unexpected feed event".into())
    }
}

#[cfg(test)]
mod feed_inventory_tests {
    use super::*;
    use alloy::{primitives::Bytes, sol_types::SolValue};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    struct Rpc {
        logs: Vec<Value>,
        feeds: BTreeMap<Address, (Address, Address)>,
        archive: bool,
        logs_available: bool,
        wrong_chain: bool,
        reorg: bool,
        root: B256,
        role_enabled: bool,
        headers: usize,
        reads: Vec<Value>,
    }
    fn token() -> Address {
        Address::repeat_byte(5)
    }
    fn module() -> Address {
        Address::repeat_byte(2)
    }
    fn feed() -> Address {
        Address::repeat_byte(6)
    }
    fn event(token: Address, clear: bool, block: u64, index: u64) -> Value {
        let topic = if clear {
            IMakinaXModule::FeedRouteCleared::SIGNATURE_HASH
        } else {
            IMakinaXModule::FeedRouteRegistered::SIGNATURE_HASH
        };
        let mut topics = vec![topic, token.into_word()];
        if !clear {
            topics.extend([feed().into_word(), B256::ZERO]);
        }
        json!({"address":module(),"topics":topics,"data":"0x","blockNumber":format!("0x{block:x}"),"blockHash":B256::repeat_byte(7),"transactionHash":B256::repeat_byte(8),"logIndex":format!("0x{index:x}"),"transactionIndex":"0x0","removed":false})
    }
    async fn rpc(
        axum::extract::State(state): axum::extract::State<Arc<Mutex<Rpc>>>,
        axum::Json(req): axum::Json<Value>,
    ) -> axum::Json<Value> {
        let mut state = state.lock().unwrap();
        state.reads.push(req.clone());
        let error = || {
            axum::Json(
                json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32000,"message":"isolated unavailable history"}}),
            )
        };
        let output = match req["method"].as_str().unwrap() {
            "eth_chainId" => json!(if state.wrong_chain { "0x2" } else { "0x1" }),
            "eth_blockNumber" => json!("0x10"),
            "eth_getCode" => {
                let block = req["params"][1]
                    .as_str()
                    .and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok())
                    .unwrap_or(16);
                if !state.archive && block < 16 {
                    return error();
                }
                json!(if block < 5 { "0x" } else { "0x6000" })
            }
            // This endpoint names no settled block, so no read here keeps feed history; these tests
            // rewrite history between reads to exercise the scan itself.
            "eth_getBlockByNumber"
                if matches!(req["params"][0].as_str(), Some("safe" | "finalized")) =>
            {
                serde_json::Value::Null
            }
            "eth_getBlockByNumber" => {
                state.headers += 1;
                let mut block =
                    alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
                block.header.inner.number = 16;
                block.header.hash = B256::repeat_byte(if state.reorg && state.headers > 1 {
                    9
                } else {
                    7
                });
                serde_json::to_value(block).unwrap()
            }
            "eth_getLogs" => {
                if !state.logs_available {
                    return error();
                }
                json!(state.logs)
            }
            "eth_call" => {
                let input: Bytes = req["params"][0]["input"]
                    .as_str()
                    .or_else(|| req["params"][0]["data"].as_str())
                    .unwrap()
                    .parse()
                    .unwrap();
                let is = |sig: &str| input[..4] == keccak256(sig)[..4];
                let address = || Address::from_slice(&input[16..36]);
                let out = if is("getOwners()") {
                    vec![Address::repeat_byte(1)].abi_encode()
                } else if is("getThreshold()") {
                    U256::from(1).abi_encode()
                } else if is("isModuleEnabled(address)") {
                    true.abi_encode()
                } else if is("allowedInstrRoot()") {
                    state.root.abi_encode()
                } else if is("operatingMode()") {
                    U256::from(2).abi_encode()
                } else if is("isGuardian(address)") || is("isOperator(address)") {
                    state.role_enabled.abi_encode()
                } else if is("accountingCurrency()") {
                    Address::repeat_byte(4).abi_encode()
                } else if is("isFeedRouteRegistered(address)") {
                    state.feeds.contains_key(&address()).abi_encode()
                } else if is("getFeedRoute(address)") {
                    state.feeds[&address()].abi_encode()
                } else if is("getFeedStaleThreshold(address)") {
                    U256::from(600).abi_encode()
                } else if is("getSwapperTargets(uint16)") {
                    (Address::ZERO, Address::ZERO).abi_encode()
                } else if [
                    "maxPositionIncreaseLossBps()",
                    "maxPositionDecreaseLossBps()",
                    "maxSwapLossBps()",
                    "instrCooldownDuration()",
                    "swapCooldownDuration()",
                    "bridgeCooldownDuration()",
                    "getMaxBridgeLossBps(uint16)",
                ]
                .iter()
                .any(|s| is(s))
                {
                    U256::ZERO.abi_encode()
                } else if is("isWhitelistedRecipient(uint256,address)") {
                    false.abi_encode()
                } else {
                    panic!("unexpected read {input}")
                };
                json!(format!("0x{}", alloy::hex::encode(out)))
            }
            other => panic!("unexpected RPC method {other}"),
        };
        axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":output}))
    }
    struct Fixture {
        _dir: tempfile::TempDir,
        ctx: PipelineCtx,
        rpc: Arc<Mutex<Rpc>>,
        server: tokio::task::JoinHandle<()>,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.abort();
        }
    }
    /// A page that straddles the settled block keeps only its settled part; the whole page is still returned.
    #[tokio::test]
    async fn a_straddling_page_keeps_only_its_settled_events() {
        let f = fixture().await;
        let (a, b) = (Address::repeat_byte(21), Address::repeat_byte(22));
        f.rpc.lock().unwrap().logs = vec![event(a, false, 5, 0), event(b, false, 12, 0)];
        let p = f.ctx.providers.get("mainnet").unwrap();
        let mut kept = Vec::new();
        let events = scan_feed_events(
            p,
            module(),
            1,
            16,
            10_000,
            Vec::new(),
            Some(10),
            &mut |to, e| kept.push((to, e.to_vec())),
        )
        .await
        .unwrap();
        assert_eq!(events.len(), 2, "the read itself sees the whole page");
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].0, 10, "kept up to the settled block");
        assert_eq!(
            kept[0].1,
            vec![ModuleEvent::FeedRouteRegistered {
                token: a,
                feed1: feed(),
                feed2: Address::ZERO
            }],
            "only events at or below it"
        );
    }
    async fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let mut ctx = service.pipeline_snapshot();
        let state = Arc::new(Mutex::new(Rpc {
            logs: vec![event(token(), false, 5, 0)],
            feeds: BTreeMap::from([(token(), (feed(), Address::ZERO))]),
            archive: true,
            logs_available: true,
            wrong_chain: false,
            reorg: false,
            root: B256::repeat_byte(9),
            role_enabled: false,
            headers: 0,
            reads: vec![],
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route("/", axum::routing::post(rpc))
            .with_state(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        ctx.settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(url));
        let cfg = ctx.settings.machines.get_mut("demo").unwrap();
        cfg.safe = Address::repeat_byte(1);
        cfg.module = module();
        cfg.deploy_block = Some(5);
        ctx.providers = crate::chain::Providers::from_settings(&ctx.settings)
            .await
            .unwrap();
        Fixture {
            _dir: dir,
            ctx,
            rpc: state,
            server,
        }
    }
    async fn snapshot(f: &Fixture) -> Snapshot {
        super::super::inspect(&f.ctx, "demo", Selection::default())
            .await
            .unwrap()
    }
    #[tokio::test]
    async fn feed_inventory_service_discovers_custom_route_and_complete_empty_state() {
        let f = fixture().await;
        let s = snapshot(&f).await;
        assert!(s.inventory_complete, "{}", s.inventory_note);
        assert_eq!(s.state.feeds[&token()].first, feed());
        assert_eq!(s.block, 16);
        assert!(
            s.inventory_note
                .contains("Bridge entries remain candidate-based")
        );
        let reads = f.rpc.lock().unwrap().reads.clone();
        assert!(
            reads
                .iter()
                .all(|r| !r["method"].as_str().unwrap().starts_with("eth_send"))
        );
        assert!(
            reads
                .iter()
                .filter(|r| r["method"] == "eth_call")
                .all(|r| r["params"][1] == "0x10")
        );
        {
            let mut r = f.rpc.lock().unwrap();
            r.logs.clear();
            r.feeds.clear();
        }
        let empty = snapshot(&f).await;
        assert!(empty.inventory_complete);
        assert!(empty.state.feeds.values().all(|r| !r.registered));
    }
    #[tokio::test]
    async fn feed_inventory_service_replays_clear_and_refuses_getter_or_history_mismatch() {
        let f = fixture().await;
        {
            let mut r = f.rpc.lock().unwrap();
            r.logs.insert(0, event(token(), true, 8, 0));
            r.feeds.clear();
        }
        let clear = snapshot(&f).await;
        assert!(clear.inventory_complete, "{}", clear.inventory_note);
        assert!(!clear.state.feeds[&token()].registered);
        f.rpc
            .lock()
            .unwrap()
            .feeds
            .insert(token(), (feed(), Address::ZERO));
        assert!(
            !snapshot(&f).await.inventory_complete,
            "cleared route is still getter-checked"
        );
        {
            let mut r = f.rpc.lock().unwrap();
            r.logs = vec![event(token(), false, 5, 0)];
            r.feeds
                .insert(token(), (Address::repeat_byte(11), Address::ZERO));
        }
        assert!(
            !snapshot(&f).await.inventory_complete,
            "route addresses must match events exactly"
        );
    }
    #[tokio::test]
    async fn feed_inventory_service_missing_bounds_bad_start_rpc_and_reorg_are_partial() {
        let mut f = fixture().await;
        f.ctx
            .settings
            .machines
            .get_mut("demo")
            .unwrap()
            .deploy_block = Some(6);
        assert!(!snapshot(&f).await.inventory_complete);
        f.ctx
            .settings
            .machines
            .get_mut("demo")
            .unwrap()
            .deploy_block = None;
        f.rpc.lock().unwrap().archive = false;
        assert!(!snapshot(&f).await.inventory_complete);
        f.ctx
            .settings
            .machines
            .get_mut("demo")
            .unwrap()
            .deploy_block = Some(5);
        {
            let mut r = f.rpc.lock().unwrap();
            r.archive = true;
            r.logs_available = false;
        }
        assert!(!snapshot(&f).await.inventory_complete);
        {
            let mut r = f.rpc.lock().unwrap();
            r.logs_available = true;
            r.reorg = true;
            r.headers = 0;
        }
        assert!(!snapshot(&f).await.inventory_complete);
        f.rpc.lock().unwrap().wrong_chain = true;
        assert!(
            super::super::inspect(&f.ctx, "demo", Selection::default())
                .await
                .is_err()
        );
    }
    #[tokio::test]
    async fn feed_inventory_service_malformed_and_foreign_events_never_claim_complete() {
        let f = fixture().await;
        for variant in [
            "removed",
            "wrong_module",
            "missing_hash",
            "wrong_range",
            "corrupt",
            "duplicate",
        ] {
            let mut log = event(token(), false, 5, 0);
            match variant {
                "removed" => log["removed"] = true.into(),
                "wrong_module" => log["address"] = json!(Address::repeat_byte(12)),
                "missing_hash" => log["transactionHash"] = Value::Null,
                "wrong_range" => log["blockNumber"] = "0x11".into(),
                "corrupt" => {
                    log["topics"] = json!([IMakinaXModule::FeedRouteRegistered::SIGNATURE_HASH])
                }
                _ => {}
            }
            f.rpc.lock().unwrap().logs = if variant == "duplicate" {
                vec![log.clone(), log]
            } else {
                vec![log]
            };
            assert!(!snapshot(&f).await.inventory_complete, "{variant}");
        }
    }
    #[tokio::test]
    async fn feed_inventory_service_corrupt_index_cannot_certify_fresh_scan() {
        let f = fixture().await;
        f.ctx
            .indexer
            .lock()
            .unwrap()
            .insert_event(&crate::indexer::EventRow {
                machine: "demo".into(),
                block: 5,
                tx_hash: format!("{:?}", B256::repeat_byte(13)),
                log_index: 0,
                kind: "FeedRouteRegistered".into(),
                initiator: "external".into(),
                payload_json: "{broken".into(),
                ts_unix: None,
            })
            .unwrap();
        let s = snapshot(&f).await;
        assert!(!s.inventory_complete);
        assert!(
            s.state.feeds[&token()].registered,
            "valid full scan still supplies candidates"
        );
    }
    #[tokio::test]
    async fn feed_inventory_post_status_reenumerates_unknown_routes_root_and_roles() {
        let f = fixture().await;
        let call = crate::owner_tx::OwnerCall {
            to: module(),
            sig: "addGuardian(address)".into(),
            args: vec![format!("{:?}", Address::repeat_byte(15))],
            summary: "fixture guardian".into(),
        };
        let plan = super::super::checkout::prepare(&f.ctx, "demo", &[], &[call])
            .await
            .unwrap();
        let root = B256::repeat_byte(10);
        {
            let mut r = f.rpc.lock().unwrap();
            r.root = root;
            r.role_enabled = true;
        }
        super::super::checkout::revalidate_post_snapshot(
            &f.ctx,
            "demo",
            &plan.assertions,
            Some(root),
        )
        .await
        .unwrap();
        assert!(
            super::super::checkout::revalidate_post_snapshot(
                &f.ctx,
                "demo",
                &plan.assertions,
                None
            )
            .await
            .is_err()
        );
        f.rpc.lock().unwrap().role_enabled = false;
        assert!(
            super::super::checkout::revalidate_post_snapshot(
                &f.ctx,
                "demo",
                &plan.assertions,
                Some(root)
            )
            .await
            .is_err()
        );
        f.rpc.lock().unwrap().role_enabled = true;
        {
            let mut r = f.rpc.lock().unwrap();
            let extra = Address::repeat_byte(16);
            r.logs.push(event(extra, false, 9, 0));
            r.feeds.insert(extra, (feed(), Address::ZERO));
        }
        assert!(
            super::super::checkout::revalidate_post_snapshot(
                &f.ctx,
                "demo",
                &plan.assertions,
                Some(root)
            )
            .await
            .is_err(),
            "a later new route is detected outside the saved selection"
        );
        {
            let mut r = f.rpc.lock().unwrap();
            r.logs.truncate(1);
            r.feeds.remove(&Address::repeat_byte(16));
            r.logs_available = false;
        }
        assert!(
            super::super::checkout::revalidate_post_snapshot(
                &f.ctx,
                "demo",
                &plan.assertions,
                Some(root)
            )
            .await
            .unwrap_err()
            .contains("inventory")
        );
    }

    #[tokio::test]
    async fn feed_inventory_service_partial_index_candidates_survive_unavailable_full_scan() {
        let f = fixture().await;
        f.ctx.indexer.lock().unwrap().insert_event(&crate::indexer::EventRow {
            machine: "demo".into(), block: 5, tx_hash: format!("{:?}", B256::repeat_byte(14)), log_index: 0,
            kind: "FeedRouteRegistered".into(), initiator: "external".into(),
            payload_json: json!({"token":token(),"feed1":feed(),"feed2":Address::ZERO,"activity_chain":"mainnet","activity_safe_address":Address::repeat_byte(1)}).to_string(), ts_unix: None,
        }).unwrap();
        // A current checkpoint cannot certify deployment coverage or replace
        // the full RPC scan, even when the indexed token getter is valid.
        f.ctx
            .indexer
            .lock()
            .unwrap()
            .set_checkpoint("demo", 16)
            .unwrap();
        f.rpc.lock().unwrap().logs_available = false;
        let s = snapshot(&f).await;
        assert!(!s.inventory_complete);
        assert!(s.state.feeds[&token()].registered);
    }

    #[tokio::test]
    async fn feed_inventory_service_discovery_cache_is_module_scoped_and_reviews_keep_tokens() {
        let mut f = fixture().await;
        f.ctx
            .settings
            .machines
            .get_mut("demo")
            .unwrap()
            .deploy_block = None;
        f.ctx
            .indexer
            .lock()
            .unwrap()
            .set_flag("deploy_block:demo", "14")
            .unwrap();
        assert!(
            snapshot(&f).await.inventory_complete,
            "legacy machine-only cache cannot narrow scan"
        );
        let before = snapshot(&f).await;
        let review = super::super::prepare(
            &f.ctx,
            "demo",
            Edit::SetControl {
                field: controls::Control::SwapLossBps,
                value: "75".into(),
            },
            Selection::default(),
            Some(before),
        )
        .await
        .unwrap();
        assert!(review.selection.tokens.contains(&token()));
        let combined = super::super::checkout::prepare(&f.ctx, "demo", &[review.id], &[])
            .await
            .unwrap();
        super::super::checkout::assert_baseline_on_provider(
            f.ctx.providers.get("mainnet").unwrap(),
            &combined,
        )
        .await
        .unwrap();
        super::super::checkout::revalidate_baseline_snapshot(&f.ctx, "demo", &combined.assertions)
            .await
            .unwrap();
        f.rpc.lock().unwrap().logs_available = false;
        assert!(
            super::super::checkout::revalidate(&f.ctx, "demo", &combined)
                .await
                .unwrap_err()
                .contains("inventory")
        );
        assert!(
            super::super::checkout::revalidate_baseline_snapshot(
                &f.ctx,
                "demo",
                &combined.assertions
            )
            .await
            .unwrap_err()
            .contains("inventory")
        );
        assert!(
            super::super::export(&f.ctx, "demo", &combined.review_ids[0])
                .await
                .err()
                .unwrap()
                .contains("inventory")
        );
    }
}
