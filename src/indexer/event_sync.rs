//! Chunked, checkpointed, resumable event backfill + follow for a machine's
//! module. Pure READ path (eth_getLogs) — compiled in both build variants.
//!
//! Initiator attribution: a log whose tx hash appears in the executions
//! ledger inherits that row's initiator (agent | human); everything else is
//! recorded as `external`.

use std::sync::Mutex;

use alloy::{
    primitives::{Address, B256},
    providers::Provider,
    rpc::types::{Filter, Log},
    sol_types::SolEvent,
};

use crate::{
    chain::{RootProvider, module::IMakinaXModule},
    error::{Error, Result},
    indexer::{EventRow, IndexerStore},
    settings::MachineConfig,
};

/// Map a log's topic0 to a known event kind.
pub fn kind_for_topic(topic: B256) -> Option<&'static str> {
    use IMakinaXModule as M;
    if topic == M::PositionManaged::SIGNATURE_HASH {
        Some("PositionManaged")
    } else if topic == M::Swap::SIGNATURE_HASH {
        Some("Swap")
    } else if topic == M::AllowedInstrRootChanged::SIGNATURE_HASH {
        Some("AllowedInstrRootChanged")
    } else if topic == M::Paused::SIGNATURE_HASH {
        Some("Paused")
    } else if topic == M::Unpaused::SIGNATURE_HASH {
        Some("Unpaused")
    } else if topic == M::Suspended::SIGNATURE_HASH {
        Some("Suspended")
    } else if topic == M::Unsuspended::SIGNATURE_HASH {
        Some("Unsuspended")
    } else if topic == M::OperatorAdded::SIGNATURE_HASH {
        Some("OperatorAdded")
    } else if topic == M::OperatorRemoved::SIGNATURE_HASH {
        Some("OperatorRemoved")
    } else if topic == M::GuardianAdded::SIGNATURE_HASH {
        Some("GuardianAdded")
    } else if topic == M::GuardianRemoved::SIGNATURE_HASH {
        Some("GuardianRemoved")
    } else if topic == M::SwapperTargetsSet::SIGNATURE_HASH {
        Some("SwapperTargetsSet")
    } else if topic == M::FeedRouteRegistered::SIGNATURE_HASH {
        Some("FeedRouteRegistered")
    } else if topic == M::FeedRouteCleared::SIGNATURE_HASH {
        Some("FeedRouteCleared")
    } else {
        None
    }
}

fn payload_for(log: &Log) -> serde_json::Value {
    use IMakinaXModule as M;
    if let Ok(ev) = log.log_decode::<M::PositionManaged>() {
        let d = ev.inner.data;
        return serde_json::json!({
            "with_valuation": d.withValuation,
            "with_accounting_checks": d.withAccountingChecks,
            "position_id": d.positionId.to_string(),
            "value": d.value.to_string(),
        });
    }
    if let Ok(ev) = log.log_decode::<M::Swap>() {
        let d = ev.inner.data;
        return serde_json::json!({
            "swapper_id": d.swapperId,
            "input_token": format!("{:?}", d.inputToken),
            "output_token": format!("{:?}", d.outputToken),
            "input_amount": d.inputAmount.to_string(),
            "output_amount": d.outputAmount.to_string(),
        });
    }
    if let Ok(ev) = log.log_decode::<M::AllowedInstrRootChanged>() {
        let d = ev.inner.data;
        return serde_json::json!({
            "old_root": format!("{:?}", d.oldRoot),
            "new_root": format!("{:?}", d.newRoot),
        });
    }
    if let Ok(ev) = log.log_decode::<M::OperatorAdded>() {
        return serde_json::json!({ "operator": format!("{:?}", ev.inner.data.newOperator) });
    }
    if let Ok(ev) = log.log_decode::<M::OperatorRemoved>() {
        return serde_json::json!({ "operator": format!("{:?}", ev.inner.data.operator) });
    }
    if let Ok(ev) = log.log_decode::<M::GuardianAdded>() {
        return serde_json::json!({ "guardian": format!("{:?}", ev.inner.data.guardian) });
    }
    if let Ok(ev) = log.log_decode::<M::GuardianRemoved>() {
        return serde_json::json!({ "guardian": format!("{:?}", ev.inner.data.guardian) });
    }
    if let Ok(ev) = log.log_decode::<M::SwapperTargetsSet>() {
        let d = ev.inner.data;
        return serde_json::json!({
            "swapper_id": d.swapperId,
            "approval_target": format!("{:?}", d.approvalTarget),
            "execution_target": format!("{:?}", d.executionTarget),
        });
    }
    if let Ok(ev) = log.log_decode::<M::FeedRouteRegistered>() {
        let d = ev.inner.data;
        return serde_json::json!({
            "token": format!("{:?}", d.token),
            "feed1": format!("{:?}", d.feed1),
            "feed2": format!("{:?}", d.feed2),
        });
    }
    if let Ok(ev) = log.log_decode::<M::FeedRouteCleared>() {
        return serde_json::json!({ "token": format!("{:?}", ev.inner.data.token) });
    }
    // Paused/Unpaused/Suspended/Unsuspended carry little data; unknown events
    // keep their topic for diagnosis.
    serde_json::json!({
        "topic0": log.topic0().map(|t| format!("{:?}", t)),
    })
}

/// Where a module scan's start block came from. There is deliberately no
/// "genesis" variant: a scan never silently begins at block 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartSource {
    /// `deploy_block` was pinned in the machine config.
    Pinned,
    /// Read from the persisted discovery cache (an earlier scan found it).
    Cached,
    /// Discovered on-chain this call, and written to the cache.
    Discovered,
}

impl StartSource {
    pub fn label(self) -> &'static str {
        match self {
            StartSource::Pinned => "pinned",
            StartSource::Cached => "cached",
            StartSource::Discovered => "discovered",
        }
    }
}

/// A resolved scan start: the block, and where it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanStart {
    pub block: u64,
    pub source: StartSource,
}

/// The `runtime_flags` key under which a machine's discovered deploy block is
/// cached. `runtime_flags` survives `reset_index`: a deploy block is immutable,
/// so re-discovering it would be waste.
pub(crate) fn deploy_cache_key(machine: &str) -> String {
    format!("deploy_block:{machine}")
}

/// The deploy block an earlier discovery cached for `machine`, if any: the
/// one checked on a single endpoint first, else the earlier
/// cache.
pub fn cached_deploy_block(store: &IndexerStore, machine: &str) -> Option<u64> {
    checked_deploy_block(store, machine).or_else(|| legacy_cached_deploy_block(store, machine))
}

/// The earlier cache, written by a search through the hedged provider that
/// could mix endpoints' answers (see
/// [`crate::onboard::discover::find_deploy_block_each`]). Read, never trusted
/// as a floor.
fn legacy_cached_deploy_block(store: &IndexerStore, machine: &str) -> Option<u64> {
    store
        .get_flag(&deploy_cache_key(machine))
        .ok()
        .flatten()
        .and_then(|v| v.parse::<u64>().ok())
}

/// `runtime_flags` key for a deploy block established on ONE
/// endpoint ([`crate::onboard::discover::find_deploy_block_each`]): a fact
/// the scan start may be raised to.
pub(crate) fn deploy_checked_key(machine: &str) -> String {
    format!("deploy_block_checked:{machine}")
}

/// `runtime_flags` key holding when (unix seconds) the deploy
/// block last could not be checked. Cleared when it is.
pub(crate) fn deploy_unchecked_key(machine: &str) -> String {
    format!("deploy_block_unchecked:{machine}")
}

/// `runtime_flags` key recording a raised scan start, as
/// `<old first block>-><new first block>`.
pub(crate) fn deploy_raised_key(machine: &str) -> String {
    format!("deploy_block_raised:{machine}")
}

/// The deploy block established on one endpoint for `machine`, if any.
pub fn checked_deploy_block(store: &IndexerStore, machine: &str) -> Option<u64> {
    store
        .get_flag(&deploy_checked_key(machine))
        .ok()
        .flatten()
        .and_then(|v| v.parse::<u64>().ok())
}

/// Whether the last try to check where `machine`'s history
/// starts could not establish it (and none has since). `health_check` says
/// `could_not_check`; nothing was moved.
pub fn history_start_unchecked(store: &IndexerStore, machine: &str) -> bool {
    checked_deploy_block(store, machine).is_none()
        && matches!(store.get_flag(&deploy_unchecked_key(machine)), Ok(Some(_)))
}

/// Record a deploy block established on one endpoint: the checked fact, and
/// the cache every older reader uses.
fn record_checked_deploy_block(store: &IndexerStore, machine: &str, block: u64) -> Result<()> {
    store.set_flag(&deploy_checked_key(machine), &block.to_string())?;
    store.set_flag(&deploy_cache_key(machine), &block.to_string())?;
    store.clear_flag(&deploy_unchecked_key(machine))?;
    Ok(())
}

/// `runtime_flags` key for where `module` was created, as
/// several sources agreed ([`crate::onboard::discover::agreed_deploy_block`]).
/// Holds the block, `disagree:<configured>` (sources differ; asked again
/// only when the configured value changes) or `unknown:<unix>` (asked again
/// after [`DEPLOY_CHECK_RETRY_S`]). Keyed by module: a new module is a new
/// question.
pub(crate) fn deploy_agreed_key(machine: &str, module: Address) -> String {
    format!("deploy_block_agreed:{machine}:{module:#x}")
}

/// `runtime_flags` key recording a scan start lowered from the
/// configured `deploy_block` to the agreed one, as `<configured>-><agreed>`,
/// so it is done once per pair.
pub(crate) fn deploy_lowered_key(machine: &str) -> String {
    format!("deploy_block_lowered:{machine}")
}

/// Forget everything read for `machine` from its module: the index
/// ([`IndexerStore::reset`]) and the deploy block found for it. Used when the
/// machine moves to a new module, so the next sync finds the new module's
/// deploy block and reads it from there; the old module's history (and its
/// start) would otherwise hide roles set on the new module.
pub(crate) fn forget_module_history(store: &IndexerStore, machine: &str) -> Result<()> {
    store.reset(Some(machine))?;
    for key in [
        deploy_cache_key(machine),
        deploy_checked_key(machine),
        deploy_unchecked_key(machine),
        deploy_raised_key(machine),
        deploy_lowered_key(machine),
    ] {
        store.clear_flag(&key)?;
    }
    Ok(())
}

/// `runtime_flags` key for the last module switch of `machine` (PR 164 R1): the module it moved
/// to and the newest block when it did. Survives `reset_index` like the deploy cache.
pub(crate) fn module_switch_key(machine: &str) -> String {
    format!("module_switch:{machine}")
}

/// Record that `machine` moved to `module` when the network's newest block was `at` (`None`:
/// unknown, so a reader uses its own head). Written by the migration, never by a sync.
pub(crate) fn record_module_switch(
    store: &IndexerStore,
    machine: &str,
    module: Address,
    at: Option<u64>,
) -> Result<()> {
    let value = serde_json::json!({"module": format!("{module:#x}"), "at": at});
    store.set_flag(&module_switch_key(machine), &value.to_string())
}

/// The last recorded module switch of `machine`: the module it moved to and the block, if known.
/// `Err` when a record is there but can't be read (a reader must not take that as "no switch").
pub fn module_switch(
    store: &IndexerStore,
    machine: &str,
) -> std::result::Result<Option<(Address, Option<u64>)>, &'static str> {
    const UNREADABLE: &str = "module switch record unreadable";
    let Some(raw) = store
        .get_flag(&module_switch_key(machine))
        .map_err(|_| UNREADABLE)?
    else {
        return Ok(None);
    };
    let v: serde_json::Value = serde_json::from_str(&raw).map_err(|_| UNREADABLE)?;
    let module = v["module"]
        .as_str()
        .and_then(|m| m.parse::<Address>().ok())
        .ok_or(UNREADABLE)?;
    let at = match &v["at"] {
        serde_json::Value::Null => None,
        n => Some(n.as_u64().ok_or(UNREADABLE)?),
    };
    Ok(Some((module, at)))
}

/// The creation block several sources agreed on for `module`.
pub fn agreed_deploy_block(store: &IndexerStore, machine: &str, module: Address) -> Option<u64> {
    store
        .get_flag(&deploy_agreed_key(machine, module))
        .ok()
        .flatten()
        .and_then(|v| v.parse::<u64>().ok())
}

/// The block a scan starts from given the configured
/// `deploy_block` (`pinned`, `0` meaning none) and the agreed one: the lower
/// of the two. A configured value set too high silently skipped history; one
/// set too low only reads more.
pub fn scan_floor(pinned: Option<u64>, agreed: Option<u64>) -> Option<u64> {
    match (pinned.filter(|b| *b > 0), agreed) {
        (Some(p), Some(a)) => Some(p.min(a)),
        (p, None) => p,
        (None, Some(_)) => None,
    }
}

/// For `health_check`, the configured `deploy_block` when it
/// differs from the creation block Orbit's sources agreed on, in plain
/// words, and the block reads start from. `None` when they match or there
/// is no agreed block (nothing is flagged on one source's word).
pub fn deploy_block_mismatch(
    store: &IndexerStore,
    machine: &str,
    cfg: &MachineConfig,
) -> Option<serde_json::Value> {
    let pinned = cfg.deploy_block.filter(|b| *b > 0)?;
    let agreed = agreed_deploy_block(store, machine, cfg.module)?;
    if pinned == agreed {
        return None;
    }
    let note = if pinned > agreed {
        format!(
            "The start block in this Safe's settings ({pinned}) is later than the block its \
             module was created at ({agreed}), so activity in between was skipped. Orbit now \
             reads from {agreed}. To make it match, remove the deploy_block line or set it to \
             {agreed}."
        )
    } else {
        format!(
            "The start block in this Safe's settings ({pinned}) is earlier than the block its \
             module was created at ({agreed}). Nothing is missed; reading only takes longer. \
             To make it match, remove the deploy_block line or set it to {agreed}."
        )
    };
    Some(serde_json::json!({
        "configured": pinned,
        "checked": agreed,
        "reading_from": pinned.min(agreed),
        "note": note,
    }))
}

/// With a configured `deploy_block`, ask Orbit's sources (the
/// configured endpoints and the compiled-in references, each on its own)
/// where the module was created, when that is due, and record the answer.
/// Returns the agreed block, if any. Fewer than two sources: not asked.
async fn agree_when_due(
    endpoints: &[String],
    machine: &str,
    cfg: &MachineConfig,
    pinned: u64,
    store: &Mutex<IndexerStore>,
) -> Result<Option<u64>> {
    let key = deploy_agreed_key(machine, cfg.module);
    let now = chrono::Utc::now().timestamp();
    let stored = { store.lock().unwrap().get_flag(&key)? };
    let due = match stored.as_deref() {
        None => true,
        Some(v) => match v.parse::<u64>() {
            Ok(block) => return Ok(Some(block)),
            Err(_) => {
                if let Some(at) = v.strip_prefix("unknown:") {
                    at.parse::<i64>()
                        .map_or(true, |t| now.saturating_sub(t) >= DEPLOY_CHECK_RETRY_S)
                } else {
                    v.strip_prefix("disagree:") != Some(pinned.to_string().as_str())
                }
            }
        },
    };
    if !due {
        return Ok(None);
    }
    let mut sources: Vec<String> = Vec::new();
    for url in endpoints
        .iter()
        .cloned()
        .chain(crate::onboard::reference_rpc::endpoints(&cfg.chain))
    {
        let norm = |u: &str| u.trim().trim_end_matches('/').to_ascii_lowercase();
        if !sources.iter().any(|s| norm(s) == norm(&url)) {
            sources.push(url);
        }
    }
    if sources.len() < 2 {
        return Ok(None);
    }
    use crate::onboard::discover::DeployAgreement;
    let answer =
        crate::onboard::discover::agreed_deploy_block(&sources, cfg.module, DEPLOY_CHECK_BUDGET)
            .await;
    let (value, agreed) = match answer {
        DeployAgreement::Agreed(b) => (b.to_string(), Some(b)),
        DeployAgreement::Disagree => (format!("disagree:{pinned}"), None),
        DeployAgreement::Unknown => (format!("unknown:{now}"), None),
    };
    store.lock().unwrap().set_flag(&key, &value)?;
    Ok(agreed)
}

/// How long a deploy block that could not be checked waits before it is
/// asked again: the search is a few dozen reads per endpoint, not one.
const DEPLOY_CHECK_RETRY_S: i64 = 3_600;

/// The time one deploy-block check may take inside a sync.
const DEPLOY_CHECK_BUDGET: std::time::Duration = std::time::Duration::from_secs(20);

/// The one place a module scanner learns where a module's history starts.
///
/// Resolution order, each durable and each announcing its source:
/// 1. `pinned` — the config's `deploy_block`;
/// 2. the discovery cache (`runtime_flags`), if an earlier scan found it;
/// 3. on-chain discovery via [`find_deploy_block`], cached on success.
///
/// It **never** falls back to genesis. Discovery failures preserve the RPC
/// cause; archive guidance requires an explicit historical-state refusal.
/// An error carries the relevant remedy, so a caller learns in seconds rather
/// than after a multi-minute block-zero scan. The indexer (`sync_machine`)
/// and the migration exporter both route through this.
pub async fn resolve_scan_start(
    provider: &RootProvider,
    module: Address,
    machine: &str,
    pinned: Option<u64>,
    store: &Mutex<IndexerStore>,
) -> Result<ScanStart> {
    resolve_scan_start_with_endpoints(provider, &[], module, machine, pinned, store).await
}

/// [`resolve_scan_start`], given the chain's configured endpoint list, so a
/// discovery is asked of each endpoint on its own (see
/// [`crate::onboard::discover::find_deploy_block_each`]). A pinned `0` is the
/// placeholder a config can carry, not a block: it is resolved like none.
pub async fn resolve_scan_start_with_endpoints(
    provider: &RootProvider,
    endpoints: &[String],
    module: Address,
    machine: &str,
    pinned: Option<u64>,
    store: &Mutex<IndexerStore>,
) -> Result<ScanStart> {
    if let Some(block) = pinned.filter(|b| *b > 0) {
        // A creation block Orbit's sources agreed on, when
        // lower, wins: a configured value set too high skips history.
        let agreed = { agreed_deploy_block(&store.lock().unwrap(), machine, module) };
        return Ok(match agreed {
            Some(a) if a < block => ScanStart {
                block: a,
                source: StartSource::Cached,
            },
            _ => ScanStart {
                block,
                source: StartSource::Pinned,
            },
        });
    }
    // Guard bound in its own scope so it never lives across the await below —
    // the poller future must stay Send (same discipline as `sync_machine`).
    let (cached, history) = {
        let g = store.lock().unwrap();
        (cached_deploy_block(&g, machine), g.history_owner(machine)?)
    };
    if let Some(block) = cached {
        return Ok(ScanStart {
            block,
            source: StartSource::Cached,
        });
    }
    let block = crate::onboard::discover::find_deploy_block_each(provider, endpoints, module)
        .await
        .map_err(deploy_discovery_failure)?;
    {
        let g = store.lock().unwrap();
        // The search takes a while: the name may stand for another wallet by now.
        if g.history_owner(machine)? == history {
            record_checked_deploy_block(&g, machine, block)?;
        }
    }
    Ok(ScanStart {
        block,
        source: StartSource::Discovered,
    })
}

/// Seconds a failed search for where a Safe's history starts is not repeated
/// for the same key by [`resolve_scan_start_backed_off`] (#256).
pub const DEPLOY_SEARCH_BACKOFF_S: i64 = 300;

fn deploy_search_failed_key(key: &str) -> String {
    format!("deploy_search_failed:{key}")
}

/// [`resolve_scan_start_with_endpoints`] for a caller that asks on every read,
/// such as the owner page (#256). A search that failed is not asked again for
/// [`DEPLOY_SEARCH_BACKOFF_S`], so page polls never become a stream of old-block
/// reads an endpoint refuses. A pinned or cached block is answered at once and
/// is never held back.
pub async fn resolve_scan_start_backed_off(
    provider: &RootProvider,
    endpoints: &[String],
    module: Address,
    key: &str,
    pinned: Option<u64>,
    store: &Mutex<IndexerStore>,
) -> Result<ScanStart> {
    let now = chrono::Utc::now().timestamp();
    let held = {
        let g = store.lock().unwrap();
        pinned.filter(|b| *b > 0).is_none()
            && cached_deploy_block(&g, key).is_none()
            && g.get_flag(&deploy_search_failed_key(key))?
                .and_then(|v| v.parse::<i64>().ok())
                .is_some_and(|t| now.saturating_sub(t) < DEPLOY_SEARCH_BACKOFF_S)
    };
    if held {
        return Err(Error::Rpc(
            "the search for where this Safe's history starts failed a moment ago; it is asked again shortly"
                .into(),
        ));
    }
    let found =
        resolve_scan_start_with_endpoints(provider, endpoints, module, key, pinned, store).await;
    {
        let g = store.lock().unwrap();
        match &found {
            Ok(_) => g.clear_flag(&deploy_search_failed_key(key))?,
            Err(_) => g.set_flag(&deploy_search_failed_key(key), &now.to_string())?,
        }
    }
    found
}

/// The first block a sync reads, never below the module's
/// deploy block when that block is a known fact.
///
/// The floor is the config's `deploy_block`, else a deploy block established
/// on one endpoint. A machine started from the earlier cache (a search
/// through the hedged provider, which could land far below the real block)
/// and still more than one range behind has it checked here, once: on
/// success the start is raised to the deploy block (checkpoint = deploy - 1),
/// logged and recorded; when it can't be checked nothing moves, the time is
/// recorded (`health_check` says `could_not_check`), and it is asked again
/// after [`DEPLOY_CHECK_RETRY_S`]. Never a guessed block.
async fn start_at_or_after_deploy(
    provider: &RootProvider,
    endpoints: &[String],
    machine: &str,
    cfg: &MachineConfig,
    store: &Mutex<IndexerStore>,
    head: u64,
    start: u64,
    chunk: u64,
) -> Result<u64> {
    let (checked, legacy, failed_at) = {
        let g = store.lock().unwrap();
        (
            checked_deploy_block(&g, machine),
            legacy_cached_deploy_block(&g, machine),
            g.get_flag(&deploy_unchecked_key(machine))?
                .and_then(|v| v.parse::<i64>().ok()),
        )
    };
    // A configured `deploy_block` is checked against the
    // creation block Orbit's sources agree on, and the scan reads from the
    // lower of the two. A start the configured value put above the agreed
    // block is lowered once (per pair): the history in between is read.
    let pinned = cfg.deploy_block.filter(|b| *b > 0);
    let agreed = match pinned {
        Some(p) => agree_when_due(endpoints, machine, cfg, p, store).await?,
        None => None,
    };
    if let (Some(p), Some(a)) = (pinned, agreed)
        && a < p
        && start > a
    {
        let mark = format!("{p}->{a}");
        let g = store.lock().unwrap();
        if g.get_flag(&deploy_lowered_key(machine))?.as_deref() != Some(mark.as_str()) {
            g.still_history_of(machine, cfg)?;
            g.set_checkpoint(machine, a - 1)?;
            g.set_flag(&deploy_lowered_key(machine), &mark)?;
            drop(g);
            tracing::warn!(
                machine,
                configured = p,
                created = a,
                "the configured deploy_block is above the module's creation block; reading from the creation block"
            );
            return Ok(a);
        }
    }
    let floor = match scan_floor(pinned, agreed).or(checked) {
        Some(b) => b,
        None => {
            // Only a start the earlier search gave, with history still to
            // read: a machine at its head has nothing below it to skip.
            if legacy.is_none() || head.saturating_sub(start) < chunk.max(1) {
                return Ok(start);
            }
            let now = chrono::Utc::now().timestamp();
            if failed_at.is_some_and(|t| now.saturating_sub(t) < DEPLOY_CHECK_RETRY_S) {
                return Ok(start);
            }
            let found = tokio::time::timeout(
                DEPLOY_CHECK_BUDGET,
                crate::onboard::discover::find_deploy_block_each(provider, endpoints, cfg.module),
            )
            .await;
            match found {
                Ok(Ok(block)) => {
                    let g = store.lock().unwrap();
                    g.still_history_of(machine, cfg)?;
                    record_checked_deploy_block(&g, machine, block)?;
                    block
                }
                Ok(Err(e)) => {
                    tracing::warn!(machine, error = %crate::redact::url(&e.to_string()), "could not check where this Safe's history starts; reading on from where it is");
                    let g = store.lock().unwrap();
                    g.still_history_of(machine, cfg)?;
                    g.set_flag(&deploy_unchecked_key(machine), &now.to_string())?;
                    return Ok(start);
                }
                Err(_) => {
                    tracing::warn!(
                        machine,
                        "could not check where this Safe's history starts in time; reading on from where it is"
                    );
                    let g = store.lock().unwrap();
                    g.still_history_of(machine, cfg)?;
                    g.set_flag(&deploy_unchecked_key(machine), &now.to_string())?;
                    return Ok(start);
                }
            }
        }
    };
    if start >= floor {
        return Ok(start);
    }
    {
        let g = store.lock().unwrap();
        g.still_history_of(machine, cfg)?;
        g.set_checkpoint(machine, floor - 1)?;
        g.set_flag(&deploy_raised_key(machine), &format!("{start}->{floor}"))?;
        // A range refused below the deploy block is not needed any more.
        crate::indexer::sync_stuck::clear(&g, machine)?;
    }
    tracing::warn!(
        machine,
        from = start,
        to = floor,
        "past-activity start was below the module's deploy block; raised to it"
    );
    Ok(floor)
}

fn deploy_discovery_failure(error: Error) -> Error {
    let cause = error.to_string();
    let lower = cause.to_ascii_lowercase();
    let transport_failed = [
        "connection refused",
        "tcp connect error",
        "error sending request",
        "timed out",
        "timeout",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    let historical_unavailable = lower.contains("historical get_code_at(")
        && !transport_failed
        && [
            "missing trie node",
            "historical state is unavailable",
            "historical state not available",
            "state has been pruned",
        ]
        .iter()
        .any(|needle| lower.contains(needle));
    let next = if historical_unavailable {
        format!(
            "The RPC reports unavailable historical state. Use an RPC with the required historical state, or set `{}.deploy_block` to the module's verified creation block.",
            crate::settings::SAFE_CONFIG_PATH
        )
    } else if lower.contains("no code at ") {
        "Verify the configured chain and module address; the RPC returned no module code at the current head.".into()
    } else {
        "Check the configured RPC connection and any upstream fork source, then retry discovery. Historical-state availability has not been established.".into()
    };
    Error::Rpc(format!(
        "{cause} — deploy-block auto-discovery could not complete. {next}"
    ))
}

/// Lives with deployment discovery (`onboard::discover`), which depends only
/// on makinax; re-exported so indexer paths keep working.
pub use crate::onboard::discover::find_deploy_block;

/// `runtime_flags` key for the getLogs range a chain's connection last
/// answered. Per chain: the whole configured endpoint list answers
/// through one fallback provider, so the chain's list IS the endpoint here.
fn chunk_memory_key(chain: &str) -> String {
    let chain = crate::chain::chain_id_for(chain)
        .map(|id| id.to_string())
        .unwrap_or_else(|| chain.to_ascii_lowercase());
    format!("log_chunk:{chain}")
}

/// `runtime_flags` key for the head a machine's last sync aimed at, so
/// "caught up to block N of M" can be said after the run that stopped.
pub(crate) fn sync_head_key(machine: &str) -> String {
    format!("log_sync_head:{machine}")
}

/// The getLogs range a chain's connection last answered, if one was learned.
pub fn remembered_chunk(store: &IndexerStore, chain: &str) -> Option<u64> {
    store
        .get_flag(&chunk_memory_key(chain))
        .ok()
        .flatten()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|c| *c > 0)
}

/// The head the last sync of `machine` aimed at.
pub fn last_seen_head(store: &IndexerStore, machine: &str) -> Option<u64> {
    store
        .get_flag(&sync_head_key(machine))
        .ok()
        .flatten()
        .and_then(|v| v.parse::<u64>().ok())
}

/// A getLogs failure that says nothing about the range: the provider
/// is busy (HTTP or JSON-RPC 429, a rate limit, "too many requests", a 5xx)
/// or the request never got an answer (a transport timeout, a connection or
/// DNS failure). Those are asked again at the same size after a pause;
/// anything else is taken as a refusal of the range and shrinks it
/// ("query timeout exceeded", "exceeds limit of 10000 logs").
///
/// Matched on whole words after URLs are taken out, so a number inside a
/// hex block ("[0x1429…]") or an endpoint's path never counts.
fn is_transient_log_error(error: &str) -> bool {
    is_transient_connection_error(error)
}

/// [`is_transient_log_error`]'s test for any failure's text: the endpoint was busy or never
/// answered. Never a refusal of what was asked.
pub(crate) fn is_transient_connection_error(error: &str) -> bool {
    let text = crate::redact::no_urls(error).to_ascii_lowercase();
    let words: Vec<&str> = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let has = |phrase: &[&str]| words.windows(phrase.len()).any(|w| w == phrase);
    let status =
        |w: &str| w.len() == 3 && (w == "429" || w.starts_with('5')) && w.parse::<u16>().is_ok();
    // A status number only counts where a status is named: "HTTP error 429",
    // "status 503", "error code 429" — never a bare number ("limit of 500").
    let named_status = words
        .windows(2)
        .any(|w| matches!(w[0], "error" | "status" | "code" | "http") && status(w[1]));
    named_status
        || has(&["code", "32005"])
        || has(&["rate", "limit"])
        || has(&["rate", "limited"])
        || has(&["rate", "limits"])
        || has(&["ratelimit"])
        || has(&["too", "many", "requests"])
        || has(&["bad", "gateway"])
        || has(&["service", "unavailable"])
        || has(&["gateway", "timeout"])
        || has(&["internal", "server", "error"])
        || has(&["timed", "out"])
        || has(&["deadline", "has", "elapsed"])
        || has(&["error", "sending", "request"])
        || has(&["error", "trying", "to", "connect"])
        || has(&["connection", "refused"])
        || has(&["connection", "reset"])
        || has(&["connection", "closed"])
        || has(&["dns", "error"])
        || has(&["failed", "to", "lookup", "address"])
}

/// Whether a failed read's text says the connection failed (busy, dropped, no answer in time, or
/// an answer cut off halfway). Never an answer the network gave.
pub(crate) fn is_failed_connection(why: &str) -> bool {
    is_transient_connection_error(why)
        || why.contains("error decoding response body")
        || why.contains("request or response body error")
}

/// The block range a getLogs refusal states as its limit, e.g. HyperEVM's
/// public endpoint: "query exceeds max block range 1000". Also "max block
/// range is 1000", "max block range of 1,000" and "block range limit (1000)".
/// `None` when the text names no number; the caller then halves. The caller
/// only ever LOWERS the range with it, never below the floor.
fn stated_range_limit(error: &str) -> Option<u64> {
    let lower = error.to_ascii_lowercase();
    let at = ["max block range", "block range limit"]
        .iter()
        .find_map(|k| lower.find(k).map(|i| i + k.len()))?;
    let mut rest = lower[at..].trim_start();
    loop {
        let before = rest;
        rest = rest.trim_start_matches([':', '=', '(']).trim_start();
        for word in ["is ", "of "] {
            if let Some(r) = rest.strip_prefix(word) {
                rest = r.trim_start();
            }
        }
        if rest == before {
            break;
        }
    }
    let digits: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ',' || *c == '_')
        .filter(char::is_ascii_digit)
        .collect();
    digits.parse::<u64>().ok().filter(|n| *n > 0)
}

/// `runtime_flags` key for how many log reads in a row a chain's connection
/// answered, across runs, so the short ranges of regular
/// polls also earn a larger remembered range back.
fn chunk_run_key(chain: &str) -> String {
    format!("{}:run", chunk_memory_key(chain))
}

/// `runtime_flags` key for the first block a machine's last sync asked for,
/// so "caught up to block N" is said only when that sync moved.
pub(crate) fn sync_start_key(machine: &str) -> String {
    format!("log_sync_start:{machine}")
}

/// The first block the last sync of `machine` asked for.
pub fn last_sync_start(store: &IndexerStore, machine: &str) -> Option<u64> {
    store
        .get_flag(&sync_start_key(machine))
        .ok()
        .flatten()
        .and_then(|v| v.parse::<u64>().ok())
}

/// After this many answered log reads in a row (counted across runs, polls
/// included), the remembered range doubles (up to the configured size), so a
/// small range does not stay small after the connection improves (a new
/// endpoint, a lifted limit). A refused try halves straight back, costing one
/// request.
const CHUNK_GROWTH_AFTER: u32 = 16;

/// Sync events from the last checkpoint (or deploy block) to head.
/// Returns the number of newly inserted events.
///
/// The range the connection last answered is remembered per chain
/// ([`remembered_chunk`]), so a later run starts there instead of re-learning
/// it through a run of refusals; progress is still saved after every chunk.
pub async fn sync_machine(
    provider: &RootProvider,
    machine: &str,
    cfg: &MachineConfig,
    store: &Mutex<IndexerStore>,
    chunk: u64,
) -> Result<u64> {
    sync_machine_with_endpoints(provider, &[], machine, cfg, store, chunk).await
}

/// Said when the saved history was reset while a range was being read.
const HISTORY_RESET: &str =
    "the saved history was reset during this read; the next read starts again from the beginning";

/// [`sync_machine`], given the chain's configured endpoint list, so a range
/// the hedged provider was refused is asked of each endpoint on its own
/// (see [`crate::indexer::sync_stuck`]).
pub async fn sync_machine_with_endpoints(
    provider: &RootProvider,
    endpoints: &[String],
    machine: &str,
    cfg: &MachineConfig,
    store: &Mutex<IndexerStore>,
    chunk: u64,
) -> Result<u64> {
    use crate::indexer::sync_stuck;
    let head = provider
        .get_block_number()
        .await
        .map_err(|e| Error::Rpc(format!("get_block_number: {}", e)))?;

    // Take the checkpoint in its own scope: the temporary MutexGuard must not
    // live across the find_deploy_block await below (poller future is Send).
    let cp = {
        let g = store.lock().unwrap();
        g.still_history_of(machine, cfg)?;
        g.checkpoint(machine)?
    };
    let start = match cp {
        Some(cp) => cp + 1,
        None => {
            // Same resolution the migration exporter uses (pinned → cached →
            // discovered, never silent genesis); discovery is cached here too,
            // so the exporter and any later sync read the same answer.
            let deploy = resolve_scan_start_with_endpoints(
                provider,
                endpoints,
                cfg.module,
                machine,
                cfg.deploy_block,
                store,
            )
            .await?
            .block;
            // Checkpoint = deploy-1 so a restart resumes from deploy.
            let guard = store.lock().unwrap();
            guard.still_history_of(machine, cfg)?;
            guard.set_checkpoint(machine, deploy.saturating_sub(1))?;
            deploy
        }
    };
    // Never below the module's deploy block.
    let start =
        start_at_or_after_deploy(provider, endpoints, machine, cfg, store, head, start, chunk)
            .await?;
    if start > head {
        return Ok(0);
    }

    let configured = chunk.max(1);
    let (mut chunk, mut answered, mut run) = {
        let guard = store.lock().unwrap();
        guard.still_history_of(machine, cfg)?;
        guard.set_flag(&sync_head_key(machine), &head.to_string())?;
        guard.set_flag(&sync_start_key(machine), &start.to_string())?;
        let remembered = remembered_chunk(&guard, &cfg.chain);
        let run = guard
            .get_flag(&chunk_run_key(&cfg.chain))
            .ok()
            .flatten()
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(0);
        (
            remembered.map_or(configured, |r| r.min(configured)),
            remembered,
            run,
        )
    };
    let mut inserted = 0u64;
    let mut from = start;
    let mut attempts = 0u32;
    // Built on the first failed range only.
    let mut singles: Option<Vec<RootProvider>> = None;
    let mut refused_since: Option<tokio::time::Instant> = None;
    while from <= head {
        let to = (from + chunk - 1).min(head);
        let filter = Filter::new()
            .address(cfg.module)
            .from_block(from)
            .to_block(to);
        let answer = match provider.get_logs(&filter).await {
            Ok(logs) => Ok(logs),
            Err(e) => {
                // Any failed range, at any size. The hedge takes the first
                // RESPONSE, and a refusal ("invalid block range", "execution
                // aborted") is one, so a fast free connection's refusal could
                // halve every range to the floor while the private endpoint
                // could read it whole.
                if endpoints.len() > 1 {
                    // The hedge may return one endpoint's refusal as THE
                    // answer; ask each configured endpoint on its own.
                    let each = singles
                        .get_or_insert_with(|| sync_stuck::single_endpoint_providers(endpoints));
                    match sync_stuck::ask_each(each, &filter).await {
                        Some(logs) => Ok(logs),
                        None => Err(e),
                    }
                } else {
                    Err(e)
                }
            }
        };
        match answer {
            Ok(logs) => {
                attempts = 0;
                refused_since = None;
                {
                    let guard = store.lock().unwrap();
                    // The rows and the checkpoint that covers them are one unit, written only while
                    // the checkpoint is exactly the one this run left. Anything else is another
                    // writer's: a reset, or a new run that may be reading another module.
                    let left = from.saturating_sub(1);
                    let written = guard.atomically(|guard| {
                        guard.still_history_of(machine, cfg)?;
                        let at = guard.checkpoint(machine)?;
                        if at != Some(left) {
                            return Ok(Err(at));
                        }
                        let mut added = 0u64;
                        for log in &logs {
                            let (Some(tx_hash), Some(block)) =
                                (log.transaction_hash, log.block_number)
                            else {
                                continue;
                            };
                            let tx_hash_s = format!("{:?}", tx_hash);
                            let kind = log
                                .topic0()
                                .and_then(|t| kind_for_topic(*t))
                                .unwrap_or("unknown")
                                .to_string();
                            let initiator = guard
                                .get_execution_by_tx(&tx_hash_s)?
                                .map(|e| e.initiator)
                                .unwrap_or_else(|| "external".to_string());
                            let row = EventRow {
                                machine: machine.to_string(),
                                block,
                                tx_hash: tx_hash_s,
                                log_index: log.log_index.unwrap_or(0),
                                kind,
                                initiator,
                                payload_json: {
                                    let mut payload = payload_for(log);
                                    payload["activity_chain"] = serde_json::json!(cfg.chain);
                                    payload["activity_safe_address"] = serde_json::json!(cfg.safe);
                                    payload.to_string()
                                },
                                ts_unix: log.block_timestamp.map(|t| t as i64),
                            };
                            if guard.insert_event(&row)? {
                                added += 1;
                            }
                        }
                        guard.set_checkpoint(machine, to)?;
                        Ok(Ok(added))
                    })?;
                    let added = match written {
                        Ok(added) => added,
                        // Another run is ahead and does the work.
                        Err(Some(at)) if at > left => return Ok(inserted),
                        Err(_) => {
                            tracing::warn!(machine, from, "{HISTORY_RESET}");
                            return Err(Error::Rpc(HISTORY_RESET.into()));
                        }
                    };
                    inserted += added;
                    sync_stuck::clear(&guard, machine)?;
                    // Only a full-size answer says the range works; a
                    // clamped tail (every poll near head) proves nothing
                    // about `chunk`.
                    let span = to - from + 1;
                    if span == chunk && answered != Some(chunk) {
                        guard.set_flag(&chunk_memory_key(&cfg.chain), &chunk.to_string())?;
                        answered = Some(chunk);
                    }
                    run += 1;
                    if run >= CHUNK_GROWTH_AFTER && chunk < configured {
                        chunk = (chunk * 2).min(configured);
                        guard.set_flag(&chunk_memory_key(&cfg.chain), &chunk.to_string())?;
                        answered = Some(chunk);
                        run = 0;
                    }
                    guard.set_flag(&chunk_run_key(&cfg.chain), &run.to_string())?;
                }
                from = to + 1;
                // Be gentle with free-tier RPCs: a long backfill is a burst of
                // requests; pace it slightly.
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            Err(e) => {
                // Range-limit errors: halve the chunk. Transient errors
                // (timeouts, rate limits): retry the same range with backoff.
                if run > 0 {
                    run = 0;
                    store
                        .lock()
                        .unwrap()
                        .set_flag(&chunk_run_key(&cfg.chain), "0")?;
                }
                // Halve what was actually ASKED: a clamped tail smaller than
                // `chunk` resent at the same size would fail the same way.
                let asked = chunk.min(to - from + 1);
                // A transient failure (rate limit, 5xx, no answer) takes the
                // bounded backoff below; every other error shrinks the range.
                let text = crate::redact::no_urls(&e.to_string());
                let transient = is_transient_log_error(&text);
                if asked > crate::watchdog_runtime::LOG_CHUNK_FLOOR && !transient {
                    // A refusal that states its limit ("max block range
                    // 1000") is used directly; otherwise halve.
                    chunk = match stated_range_limit(&text) {
                        Some(limit) if limit < asked => limit,
                        _ => asked / 2,
                    }
                    .max(crate::watchdog_runtime::LOG_CHUNK_FLOOR);
                    tracing::warn!(machine, error = %text, chunk, "get_logs failed; halving chunk");
                    continue;
                }
                attempts += 1;
                if !transient {
                    // Every endpoint refused this smallest range. Wait
                    // and ask again only within the budget, and only the
                    // first time this range is met; then record and give up.
                    let started = *refused_since.get_or_insert_with(tokio::time::Instant::now);
                    let wait = std::time::Duration::from_secs(1 << attempts.min(4));
                    let known = sync_stuck::known_stuck_at(store, machine, from);
                    if !known && started.elapsed() + wait <= sync_stuck::STUCK_RETRY_BUDGET {
                        tracing::warn!(machine, error = %crate::redact::url(&e.to_string()), attempts, ?wait, "get_logs range refused by every endpoint; asking again");
                        tokio::time::sleep(wait).await;
                        continue;
                    }
                    let read_up_to_unix = if known {
                        None
                    } else {
                        let left = sync_stuck::STUCK_RETRY_BUDGET.saturating_sub(started.elapsed());
                        block_time(provider, from.saturating_sub(1), left).await
                    };
                    let now = chrono::Utc::now().timestamp();
                    let rec = sync_stuck::StuckRange {
                        from,
                        to,
                        reason: crate::redact::no_urls(&e.to_string()),
                        since_unix: now,
                        last_unix: now,
                        read_up_to_unix,
                        endpoints: endpoints.len().max(1),
                    };
                    {
                        let g = store.lock().unwrap();
                        g.still_history_of(machine, cfg)?;
                        sync_stuck::record(&g, machine, rec.clone())?;
                    }
                    tracing::warn!(
                        machine,
                        from,
                        to,
                        "past activity is stuck: every connection refused this range; giving up for this run"
                    );
                    return Err(sync_stuck::stuck_error(&rec));
                }
                if attempts <= 5 {
                    let wait = std::time::Duration::from_secs(1 << attempts.min(4));
                    tracing::warn!(machine, error = %text, attempts, ?wait, "get_logs failed; backing off and asking the same range again");
                    tokio::time::sleep(wait).await;
                    continue;
                }
                return Err(Error::Rpc(format!(
                    "get_logs [{}, {}] after {} retries: {}",
                    from,
                    to,
                    attempts - 1,
                    text
                )));
            }
        }
    }
    Ok(inserted)
}

/// The time of `block`, within `limit`, for "how old is the activity
/// record". `None` when it can't be read in time.
async fn block_time(
    provider: &RootProvider,
    block: u64,
    limit: std::time::Duration,
) -> Option<i64> {
    let header = tokio::time::timeout(limit, provider.get_block_by_number(block.into()))
        .await
        .ok()?
        .ok()??;
    i64::try_from(header.header.timestamp).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topic_mapping_covers_known_events() {
        use IMakinaXModule as M;
        assert_eq!(
            kind_for_topic(M::PositionManaged::SIGNATURE_HASH),
            Some("PositionManaged")
        );
        assert_eq!(kind_for_topic(M::Swap::SIGNATURE_HASH), Some("Swap"));
        assert_eq!(
            kind_for_topic(M::AllowedInstrRootChanged::SIGNATURE_HASH),
            Some("AllowedInstrRootChanged")
        );
        assert_eq!(kind_for_topic(M::Paused::SIGNATURE_HASH), Some("Paused"));
        assert_eq!(
            kind_for_topic(M::OperatorAdded::SIGNATURE_HASH),
            Some("OperatorAdded")
        );
        assert_eq!(
            kind_for_topic(M::GuardianAdded::SIGNATURE_HASH),
            Some("GuardianAdded")
        );
        assert_eq!(
            kind_for_topic(M::GuardianRemoved::SIGNATURE_HASH),
            Some("GuardianRemoved")
        );
        assert_eq!(
            kind_for_topic(M::SwapperTargetsSet::SIGNATURE_HASH),
            Some("SwapperTargetsSet")
        );
        assert_eq!(
            kind_for_topic(M::FeedRouteRegistered::SIGNATURE_HASH),
            Some("FeedRouteRegistered")
        );
        assert_eq!(
            kind_for_topic(M::FeedRouteCleared::SIGNATURE_HASH),
            Some("FeedRouteCleared")
        );
        assert_eq!(kind_for_topic(B256::repeat_byte(0xab)), None);
    }

    // ── resolve_scan_start: no scan ever starts at a silent genesis ──────────

    use alloy::providers::ProviderBuilder;

    fn temp_store() -> (tempfile::TempDir, Mutex<IndexerStore>) {
        let dir = tempfile::tempdir().unwrap();
        let store = IndexerStore::open(&dir.path().join("idx.sqlite3")).unwrap();
        (dir, Mutex::new(store))
    }

    /// A dead transport, never reached on the pinned/cached paths. This is not
    /// evidence that the endpoint refuses historical state.
    fn dead_provider() -> RootProvider {
        ProviderBuilder::new()
            .connect_http("http://127.0.0.1:1".parse().unwrap())
            .erased()
    }

    #[tokio::test]
    async fn a_pinned_deploy_block_needs_no_chain_and_reports_its_source() {
        let (_d, store) = temp_store();
        let start = resolve_scan_start(
            &dead_provider(),
            Address::repeat_byte(0x11),
            "demo",
            Some(1_234),
            &store,
        )
        .await
        .expect("pinned resolves without touching the chain");
        assert_eq!(start.block, 1_234);
        assert_eq!(start.source, StartSource::Pinned);
    }

    #[tokio::test]
    async fn a_cached_discovery_is_read_back_without_rediscovering() {
        let (_d, store) = temp_store();
        // Seed the cache exactly as a prior discovery would have.
        store
            .lock()
            .unwrap()
            .set_flag(&deploy_cache_key("demo"), "48979569")
            .unwrap();
        let start = resolve_scan_start(
            &dead_provider(), // discovery would fail here; the cache must win first
            Address::repeat_byte(0x22),
            "demo",
            None,
            &store,
        )
        .await
        .expect("the cache short-circuits discovery");
        assert_eq!(start.block, 48_979_569);
        assert_eq!(start.source, StartSource::Cached);
    }

    /// #256: a page that asks on every read does not repeat a failed search for
    /// where the Safe's history starts. The second ask makes no request at all,
    /// and a pinned block is still answered at once.
    #[tokio::test]
    async fn a_failed_search_is_not_repeated_on_the_next_read() {
        use alloy::{
            primitives::{Bytes, U64},
            transports::mock::Asserter,
        };
        let (_d, store) = temp_store();
        let mock = Asserter::new();
        mock.push_success(&U64::from(100));
        mock.push_success(&Bytes::from_static(&[0x60, 0]));
        mock.push_failure_msg("Archive requests require a personal token");
        let provider = ProviderBuilder::new()
            .connect_mocked_client(mock.clone())
            .erased();
        let module = Address::repeat_byte(3);
        let first =
            resolve_scan_start_backed_off(&provider, &[], module, "feed:demo", None, &store)
                .await
                .unwrap_err()
                .to_string();
        assert!(first.contains("get_code_at(50)"), "{first}");
        let again =
            resolve_scan_start_backed_off(&provider, &[], module, "feed:demo", None, &store)
                .await
                .unwrap_err()
                .to_string();
        assert!(again.contains("failed a moment ago"), "{again}");
        assert!(mock.read_q().is_empty(), "the second ask made no request");
        let pinned =
            resolve_scan_start_backed_off(&provider, &[], module, "feed:demo", Some(42), &store)
                .await
                .expect("a pinned block is never held back");
        assert_eq!(pinned.block, 42);
    }

    #[tokio::test]
    async fn discovery_preserves_nested_transport_failure_and_distinguishes_historical_refusal() {
        use alloy::{
            primitives::{Bytes, U64},
            transports::mock::Asserter,
        };
        for (failure, historical) in [
            (
                "Fork Error: Transport(Custom(\"MPP HTTP request to http://127.0.0.1:51969/ failed: HTTP request failed: error sending request: client error (Connect): tcp connect error: Connection refused (os error 61)\"))",
                false,
            ),
            ("missing trie node 0xabc", true),
            ("execution failed", false),
        ] {
            let (_d, store) = temp_store();
            let mock = Asserter::new();
            mock.push_success(&U64::from(100));
            mock.push_success(&Bytes::from_static(&[0x60, 0]));
            mock.push_failure_msg(failure);
            let provider = ProviderBuilder::new().connect_mocked_client(mock).erased();
            let error =
                resolve_scan_start(&provider, Address::repeat_byte(3), "demo", None, &store)
                    .await
                    .unwrap_err()
                    .to_string();
            assert!(error.contains("get_code_at(50)"), "{error}");
            // The cause survives; an endpoint keeps its host only (no path,
            // not even a bare `/`).
            assert!(
                error.contains(&failure.replace(":51969/ ", ":51969 ")),
                "cause preserved: {error}"
            );
            assert_eq!(
                error.contains("safes.<name>.deploy_block"),
                historical,
                "{error}"
            );
            assert_eq!(
                error.contains("The RPC reports unavailable historical state"),
                historical,
                "{error}"
            );
            assert!(!error.contains("free endpoints"));
            assert!(
                store
                    .lock()
                    .unwrap()
                    .get_flag(&deploy_cache_key("demo"))
                    .unwrap()
                    .is_none()
            );
        }
    }

    // ── the working getLogs range is remembered per chain ──────────

    fn base_cfg() -> MachineConfig {
        toml::from_str(&format!(
            "chain = \"base\"\nsafe = \"{}\"\nmodule = \"{}\"\n",
            Address::repeat_byte(0x11),
            Address::repeat_byte(0x12)
        ))
        .unwrap()
    }

    fn scripted(head: u64, logs: &[bool]) -> (alloy::transports::mock::Asserter, RootProvider) {
        use alloy::{primitives::U64, transports::mock::Asserter};
        let mock = Asserter::new();
        mock.push_success(&U64::from(head));
        for ok in logs {
            if *ok {
                mock.push_success(&Vec::<Log>::new());
            } else {
                mock.push_failure_msg("query exceeds max block range");
            }
        }
        let provider = ProviderBuilder::new()
            .connect_mocked_client(mock.clone())
            .erased();
        (mock, provider)
    }

    /// The first run learns that 100 blocks is what the connection answers
    /// (800 → 400 → 200 → 100, three refusals) and saves it; the next run
    /// starts at 100 with no refusal at all, and each chunk is checkpointed.
    #[tokio::test(start_paused = true)]
    async fn the_working_log_range_is_remembered_for_the_next_run() {
        let (_d, store) = temp_store();
        let cfg = base_cfg();
        store.lock().unwrap().set_checkpoint("demo", 99).unwrap();
        // 800 blocks to read: 3 refusals, then 8 chunks of 100.
        let mut script = vec![false, false, false];
        script.extend([true; 8]);
        let (mock, provider) = scripted(899, &script);
        sync_machine(&provider, "demo", &cfg, &store, 800)
            .await
            .unwrap();
        assert!(mock.read_q().is_empty(), "every scripted answer was used");
        {
            let g = store.lock().unwrap();
            assert_eq!(remembered_chunk(&g, "base"), Some(100));
            assert_eq!(remembered_chunk(&g, "mainnet"), None, "per chain");
            assert_eq!(g.checkpoint("demo").unwrap(), Some(899));
            g.set_checkpoint("demo", 99).unwrap();
        }
        // Second run: exactly eight answered chunks of 100, no refusal. A
        // run that restarted at 800 would leave seven answers unused.
        let (mock, provider) = scripted(899, &[true; 8]);
        sync_machine(&provider, "demo", &cfg, &store, 800)
            .await
            .unwrap();
        assert!(
            mock.read_q().is_empty(),
            "started from the remembered range"
        );
        assert_eq!(store.lock().unwrap().checkpoint("demo").unwrap(), Some(899));
    }

    /// A refusal that states its limit is used directly: HyperEVM's public
    /// endpoint says "max block range 1000", so 5000 goes straight to 1000
    /// (not 2500, 1250, 625), and 1000 is what is remembered.
    #[tokio::test(start_paused = true)]
    async fn a_stated_block_range_limit_is_used_directly_and_remembered() {
        use alloy::{primitives::U64, transports::mock::Asserter};
        assert_eq!(
            stated_range_limit("error code -32602: query exceeds max block range 1000"),
            Some(1000)
        );
        assert_eq!(
            stated_range_limit("Max Block Range: 500 exceeded"),
            Some(500)
        );
        assert_eq!(stated_range_limit("max block range is 1000"), Some(1000));
        assert_eq!(stated_range_limit("max block range of 1,000"), Some(1000));
        assert_eq!(stated_range_limit("block range limit (1000)"), Some(1000));
        assert_eq!(stated_range_limit("max block range exceeded"), None);
        assert_eq!(
            stated_range_limit("max block range 99999999999999999999999"),
            None,
            "an overflowing number is ignored (halving)"
        );
        assert_eq!(stated_range_limit("request limit reached"), None);

        let (_d, store) = temp_store();
        let cfg: MachineConfig = toml::from_str(&format!(
            "chain = \"hyperevm\"\nsafe = \"{}\"\nmodule = \"{}\"\n",
            Address::repeat_byte(0x11),
            Address::repeat_byte(0x12)
        ))
        .unwrap();
        store.lock().unwrap().set_checkpoint("hl", 0).unwrap();
        let mock = Asserter::new();
        mock.push_success(&U64::from(3_000));
        mock.push_failure_msg("error code -32602: query exceeds max block range 1000");
        for _ in 0..3 {
            mock.push_success(&Vec::<Log>::new());
        }
        let provider = ProviderBuilder::new()
            .connect_mocked_client(mock.clone())
            .erased();
        sync_machine(&provider, "hl", &cfg, &store, 5_000)
            .await
            .unwrap();
        assert!(
            mock.read_q().is_empty(),
            "one refusal, then three chunks of 1000"
        );
        let g = store.lock().unwrap();
        assert_eq!(g.checkpoint("hl").unwrap(), Some(3_000));
        assert_eq!(remembered_chunk(&g, "hyperevm"), Some(1_000));
    }

    /// The fresh-read time limit can only cut the sync between
    /// whole chunks, so the saved checkpoint is always a chunk boundary and
    /// the progress reads back from it.
    #[tokio::test(start_paused = true)]
    async fn a_time_limit_cut_leaves_a_consistent_checkpoint() {
        let (_d, store) = temp_store();
        let cfg = base_cfg();
        store.lock().unwrap().set_checkpoint("demo", 99).unwrap();
        let (_mock, provider) = scripted(1_099, &[true; 10]);
        // Chunks answer at once and pace 100 ms apart: three are done by 250 ms.
        let cut = tokio::time::timeout(
            std::time::Duration::from_millis(250),
            sync_machine(&provider, "demo", &cfg, &store, 100),
        )
        .await;
        assert!(cut.is_err(), "cut by the limit");
        let at = store.lock().unwrap().checkpoint("demo").unwrap().unwrap();
        assert_eq!((at - 99) % 100, 0, "a chunk boundary: {at}");
        assert!(at > 99 && at < 1_099, "{at}");
        assert_eq!(
            crate::portfolio::catch_up_progress_this_run(&store, "demo"),
            Some((at, 1_099))
        );
    }

    /// The saved history changes while a range is being read (the pause between chunks stands in for
    /// the wait on the connection): the run may only write on top of the history it started from.
    #[tokio::test(start_paused = true)]
    async fn a_reset_during_a_run_is_never_covered_by_the_runs_checkpoint() {
        // What the other writer does at 250 ms (three ranges read), whether the run then fails, the
        // checkpoint left, and how many of the run's rows are saved: each range has one.
        type Change = fn(&IndexerStore);
        let cases: [(&str, Change, bool, Option<u64>, usize); 5] = [
            ("reset", |s| s.reset(Some("demo")).unwrap(), true, None, 0),
            (
                "reset, then a new run's first ranges",
                |s| {
                    s.reset(Some("demo")).unwrap();
                    s.set_checkpoint("demo", 50).unwrap();
                },
                true,
                Some(50),
                0,
            ),
            (
                "reset, then a new run starts inside this run's next range",
                |s| {
                    s.reset(Some("demo")).unwrap();
                    s.set_checkpoint("demo", 450).unwrap();
                },
                false,
                Some(450),
                0,
            ),
            (
                "another run is ahead",
                |s| s.set_checkpoint("demo", 5_000).unwrap(),
                false,
                Some(5_000),
                3,
            ),
            ("nothing", |_| {}, false, Some(1_099), 10),
        ];
        for (what, change, fails, left, rows) in cases {
            let (_d, store) = temp_store();
            let cfg = base_cfg();
            store.lock().unwrap().set_checkpoint("demo", 99).unwrap();
            let (mock, provider) = scripted(1_099, &[]);
            for block in (150..=1_050u64).step_by(100) {
                mock.push_success(&serde_json::json!([{
                    "address": cfg.module,
                    "topics": [IMakinaXModule::Swap::SIGNATURE_HASH],
                    "data": "0x",
                    "blockNumber": format!("{block:#x}"),
                    "blockHash": B256::repeat_byte(1),
                    "transactionHash": B256::left_padding_from(&block.to_be_bytes()),
                    "transactionIndex": "0x0",
                    "logIndex": "0x0",
                    "removed": false,
                }]));
            }
            let (run, ()) =
                tokio::join!(sync_machine(&provider, "demo", &cfg, &store, 100), async {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                    let g = store.lock().unwrap();
                    assert!(g.checkpoint("demo").unwrap().unwrap() > 99, "mid-run");
                    change(&g);
                });
            match run {
                Err(e) => assert!(fails && e.to_string().contains("was reset"), "{what}: {e}"),
                Ok(_) => assert!(!fails, "{what}"),
            }
            let g = store.lock().unwrap();
            assert_eq!(g.checkpoint("demo").unwrap(), left, "{what}");
            let saved = g.events_between("demo", 0, 2_000, 100).unwrap();
            assert_eq!(saved.len(), rows, "{what}");
        }
    }

    /// A rate limit is not a range refusal. The same range is asked
    /// again after a pause, at the same size, and nothing is remembered as
    /// smaller.
    #[tokio::test(start_paused = true)]
    async fn a_rate_limit_retries_the_same_range_and_keeps_its_size() {
        use alloy::{primitives::U64, transports::mock::Asserter};
        let (_d, store) = temp_store();
        let cfg = base_cfg();
        store.lock().unwrap().set_checkpoint("demo", 0).unwrap();
        let mock = Asserter::new();
        mock.push_success(&U64::from(1_000));
        mock.push_failure_msg("HTTP error 429 with body: Too Many Requests");
        mock.push_success(&Vec::<Log>::new());
        let provider = ProviderBuilder::new()
            .connect_mocked_client(mock.clone())
            .erased();
        sync_machine(&provider, "demo", &cfg, &store, 1_000)
            .await
            .unwrap();
        assert!(mock.read_q().is_empty(), "1000 limited, then 1000 again");
        assert_eq!(
            store.lock().unwrap().checkpoint("demo").unwrap(),
            Some(1_000)
        );
        assert_ne!(
            remembered_chunk(&store.lock().unwrap(), "base"),
            Some(500),
            "a rate limit must not shrink the remembered range"
        );
    }

    /// Every refusal that is not clearly transient shrinks the
    /// window, whatever its wording (here: wordings makinax's range list does
    /// not know, and Infura's, whose hex block range holds "429").
    #[tokio::test(start_paused = true)]
    async fn refusals_of_any_wording_shrink_the_window() {
        use alloy::{primitives::U64, transports::mock::Asserter};
        for refusal in [
            "query timeout exceeded",
            "exceeds limit of 10000 logs",
            "too many logs",
            "query returned more than 10000 results. Try with this block range [0x1429A10, 0x1429E0F].",
        ] {
            let (_d, store) = temp_store();
            let cfg = base_cfg();
            store.lock().unwrap().set_checkpoint("demo", 0).unwrap();
            let mock = Asserter::new();
            mock.push_success(&U64::from(1_000));
            mock.push_failure_msg(refusal);
            mock.push_success(&Vec::<Log>::new());
            mock.push_success(&Vec::<Log>::new());
            let provider = ProviderBuilder::new()
                .connect_mocked_client(mock.clone())
                .erased();
            sync_machine(&provider, "demo", &cfg, &store, 1_000)
                .await
                .unwrap_or_else(|e| panic!("{refusal}: {e}"));
            assert!(
                mock.read_q().is_empty(),
                "{refusal}: 1000 refused, then 500 + 500"
            );
            assert_eq!(
                remembered_chunk(&store.lock().unwrap(), "base"),
                Some(500),
                "{refusal}"
            );
        }
    }

    /// The transient list is matched on words, never inside a
    /// number or a URL.
    #[test]
    fn only_clearly_transient_failures_are_retried_at_the_same_size() {
        for transient in [
            "HTTP error 429 with body: {}",
            "server returned an error response: error code 429: Too Many Requests",
            "server returned an error response: error code -32005: rate limited",
            "rate limit exceeded",
            "HTTP error 503 with body: Service Unavailable",
            "502 Bad Gateway",
            "error sending request for url (https://rpc.example/): operation timed out",
            "Log read timed out",
            "error trying to connect: dns error: failed to lookup address information",
            "connection reset by peer",
        ] {
            assert!(is_transient_log_error(transient), "{transient}");
        }
        for refusal in [
            "query timeout exceeded",
            "exceeds limit of 500 logs",
            "too many logs",
            "block range [0x1429A10, 0x5000000] is too large",
            "rejected: https://rpc.example/429/rate-limit/too-many-requests",
        ] {
            assert!(!is_transient_log_error(refusal), "{refusal}");
        }
    }

    /// A provider URL (with its key) never reaches the error.
    #[tokio::test(start_paused = true)]
    async fn a_failed_read_never_carries_the_provider_url() {
        use alloy::{primitives::U64, transports::mock::Asserter};
        let (_d, store) = temp_store();
        let cfg = base_cfg();
        store.lock().unwrap().set_checkpoint("demo", 0).unwrap();
        let mock = Asserter::new();
        mock.push_success(&U64::from(1_000));
        for _ in 0..6 {
            mock.push_failure_msg(
                "error sending request for url (https://mainnet.infura.io/v3/SECRETKEY123): operation timed out",
            );
        }
        let provider = ProviderBuilder::new()
            .connect_mocked_client(mock.clone())
            .erased();
        let err = sync_machine(&provider, "demo", &cfg, &store, 1_000)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("after 5 retries"), "{err}");
        assert!(
            !err.contains("SECRETKEY123") && !err.contains("infura.io/v3"),
            "{err}"
        );
    }

    /// A stated limit never ENLARGES a request: "max block range 10000" on a
    /// 5000 request halves instead.
    #[tokio::test(start_paused = true)]
    async fn a_stated_limit_larger_than_the_request_is_ignored() {
        use alloy::{primitives::U64, transports::mock::Asserter};
        let (_d, store) = temp_store();
        let cfg = base_cfg();
        store.lock().unwrap().set_checkpoint("demo", 0).unwrap();
        let mock = Asserter::new();
        mock.push_success(&U64::from(5_000));
        mock.push_failure_msg("max block range 10000");
        mock.push_success(&Vec::<Log>::new());
        mock.push_success(&Vec::<Log>::new());
        let provider = ProviderBuilder::new()
            .connect_mocked_client(mock.clone())
            .erased();
        sync_machine(&provider, "demo", &cfg, &store, 5_000)
            .await
            .unwrap();
        assert!(mock.read_q().is_empty(), "5000 refused, then 2500 + 2500");
        assert_eq!(
            remembered_chunk(&store.lock().unwrap(), "base"),
            Some(2_500)
        );
    }

    /// Polls near head ask clamped tails. A refused tail halves
    /// what was ASKED (30 to 15, not 100 to 50), and answered reads counted
    /// across polls still grow the remembered range back.
    #[tokio::test(start_paused = true)]
    async fn polls_halve_what_they_asked_and_still_grow_the_range_back() {
        let (_d, store) = temp_store();
        let cfg = base_cfg();
        {
            let g = store.lock().unwrap();
            g.set_flag(&chunk_memory_key("base"), "100").unwrap();
            g.set_checkpoint("demo", 0).unwrap();
        }
        let (mock, provider) = scripted(30, &[false, true, true]);
        sync_machine(&provider, "demo", &cfg, &store, 1_000)
            .await
            .unwrap();
        assert!(mock.read_q().is_empty(), "30 refused, then 15 + 15");
        assert_eq!(remembered_chunk(&store.lock().unwrap(), "base"), Some(15));
        // Two answered so far; fourteen 15-block polls make sixteen.
        let mut head = 30;
        for poll in 1..=14 {
            head += 15;
            let (mock, provider) = scripted(head, &[true]);
            sync_machine(&provider, "demo", &cfg, &store, 1_000)
                .await
                .unwrap();
            assert!(mock.read_q().is_empty(), "poll {poll}");
            let want = if poll < 14 { 15 } else { 30 };
            assert_eq!(
                remembered_chunk(&store.lock().unwrap(), "base"),
                Some(want),
                "poll {poll}"
            );
        }
    }

    /// A remembered small range grows back after a run of answered chunks, so
    /// a better connection is not held to the old limit forever.
    #[tokio::test(start_paused = true)]
    async fn a_remembered_range_grows_back_after_a_run_of_answers() {
        let (_d, store) = temp_store();
        let cfg = base_cfg();
        {
            let g = store.lock().unwrap();
            g.set_flag(&chunk_memory_key("base"), "10").unwrap();
            g.set_checkpoint("demo", 0).unwrap();
        }
        // 16 chunks of 10 (blocks 1..=160), then one of 20 (161..=180).
        let (mock, provider) = scripted(180, &[true; 17]);
        sync_machine(&provider, "demo", &cfg, &store, 1_000)
            .await
            .unwrap();
        assert!(mock.read_q().is_empty());
        assert_eq!(remembered_chunk(&store.lock().unwrap(), "base"), Some(20));
    }

    /// A sync that stops part way leaves what it reached and the head it
    /// aimed at, so the next answer can say "caught up to block N of M".
    #[tokio::test(start_paused = true)]
    async fn a_sync_that_stops_part_way_leaves_its_progress() {
        let (_d, store) = temp_store();
        let cfg = base_cfg();
        store.lock().unwrap().set_checkpoint("demo", 99).unwrap();
        // Two chunks of 100 answer; then every request fails.
        let (_mock, provider) = scripted(799, &[true, true]);
        let err = sync_machine(&provider, "demo", &cfg, &store, 100)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("get_logs"), "{err}");
        let g = store.lock().unwrap();
        assert_eq!(g.checkpoint("demo").unwrap(), Some(299));
        assert_eq!(last_seen_head(&g, "demo"), Some(799));
        drop(g);
        assert_eq!(
            crate::portfolio::catch_up_progress(&store, "demo"),
            Some((299, 799))
        );
    }

    #[test]
    fn head_failure_does_not_establish_historical_refusal() {
        let error = deploy_discovery_failure(Error::Rpc(
            "get_code_at(100): missing trie node 0xabc".into(),
        ))
        .to_string();
        assert!(!error.contains("safes.<name>.deploy_block"));
        assert!(error.contains("Historical-state availability has not been established"));
        let error =
            deploy_discovery_failure(Error::Rpc("no code at 0xabc at head block 100".into()))
                .to_string();
        assert!(error.contains("Verify the configured chain and module address"));
        assert!(!error.contains("safes.<name>.deploy_block"));
    }

    /// An unpinned module with no cache and a dead RPC refuses without caching
    /// genesis or diagnosing unavailable historical state.
    #[tokio::test]
    async fn unpinned_with_dead_rpc_refuses_without_claiming_archive_failure() {
        let (_d, store) = temp_store();
        let err = resolve_scan_start(
            &dead_provider(),
            Address::repeat_byte(0x33),
            "demo",
            None,
            &store,
        )
        .await
        .expect_err("a dead RPC cannot discover, so this must refuse rather than pick 0");
        let msg = err.to_string();
        assert!(
            msg.contains("Check the configured RPC connection"),
            "the remedy must address the failed connection, got: {msg}"
        );
        assert!(
            !msg.contains("deploy_block") && !msg.contains("free endpoints"),
            "transport failure must not imply archive refusal, got: {msg}"
        );
        // And nothing was cached from a failed discovery.
        assert!(
            store
                .lock()
                .unwrap()
                .get_flag(&deploy_cache_key("demo"))
                .unwrap()
                .is_none()
        );
    }
}

/// What an agent should do about a broadcast that never mined. No silent
/// auto-replacement is attempted; the remediation is explicit. It applies
/// only to a transaction the chain was asked about and does not have, whose
/// original key can never re-send because `already_broadcast` refuses it
/// while the operations row carries a hash.
pub const DROPPED_TX_REMEDIATION: &str = crate::broadcast_outcome::DROPPED_REMEDIATION;

/// Budget reconciliation: executions stuck in `dropped` are checked against
/// the chain. `lookup` returns the receipt probe, injectable so the decision
/// logic is unit-testable without a chain.
///
/// - receipt success ⇒ the tx landed after all: keep the charge, status → success
/// - receipt reverted ⇒ release the charge, status → reverted
/// - still unknown after `lost_after_s` ⇒ release the charge, status → lost
///
/// Every state change writes a BudgetReconciled event row.
pub fn reconcile_dropped_budget(
    store: &Mutex<IndexerStore>,
    machine: &str,
    now_unix: i64,
    lost_after_s: i64,
    lookup: impl Fn(&str) -> crate::broadcast_outcome::ReceiptProbe,
) -> Result<u32> {
    use crate::broadcast_outcome::ReceiptProbe;
    let guard = store.lock().unwrap();
    let dropped = guard.unresolved_executions(machine)?;
    let mut changed = 0;
    for ex in dropped {
        let age = now_unix - ex.ts_unix;
        let receipt = ex
            .tx_hash
            .as_deref()
            .map(&lookup)
            // No hash at all is not a clean read of a chain.
            .unwrap_or(ReceiptProbe::Unreadable);
        let mined_block = match receipt {
            ReceiptProbe::Mined(_, block) => block,
            _ => None,
        };
        let (new_status, action, release) = match receipt {
            ReceiptProbe::Mined(true, _) => ("success", "kept_charge", false),
            ReceiptProbe::Mined(false, _) => ("reverted", "released", true),
            // `lost` releases the budget charge, so it needs the chain's word
            // for it: ageing may settle a question that was ASKED and came
            // back empty, never one that could not be asked.
            // A second send at the first one's number: missing, it means the first one most likely
            // went through, so its amount stays counted and no new key is advised.
            ReceiptProbe::Absent
                if guard
                    .get_operation(&ex.idempotency_key)?
                    .is_some_and(|op| crate::reliability::first_send::is_resent(&op)) =>
            {
                continue;
            }
            ReceiptProbe::Absent if age > lost_after_s => ("lost", "released", true),
            ReceiptProbe::Absent => continue,
            ReceiptProbe::Unreadable => continue,
        };
        let released = if release {
            guard.release_spend(machine, &ex.idempotency_key, now_unix)?
        } else {
            None
        };
        guard.set_execution_status(&ex.idempotency_key, new_status)?;
        // The receipt's block, so a later settlement check can place
        // the row; without it the row could never settle.
        if let Some(block) = mined_block {
            guard.set_execution_block(&ex.idempotency_key, block)?;
        }
        let mut payload = serde_json::json!({
            "action": action,
            "new_status": new_status,
            "ref_id": ex.idempotency_key,
            "released_notional": released,
        });
        // Only the outcome this advice describes: a REVERTED transaction
        // mined, and the execute path already returns its decoded revert
        // reason.
        if new_status == "lost" {
            payload["remediation"] = serde_json::Value::String(DROPPED_TX_REMEDIATION.into());
        }
        let _ = guard.insert_event(&EventRow {
            machine: machine.to_string(),
            block: 0,
            tx_hash: ex
                .tx_hash
                .clone()
                .unwrap_or_else(|| format!("budget:{}", ex.idempotency_key)),
            log_index: u64::MAX - 2,
            kind: "BudgetReconciled".into(),
            initiator: "system".into(),
            payload_json: payload.to_string(),
            ts_unix: Some(now_unix),
        });
        // When the dropped execution was an approved review (idempotency_key
        // == pending id), its lifecycle must resolve too: the proposing agent
        // watches get_confirmation, not the executions table.
        if let Some(p) = guard.get_pending(&ex.idempotency_key)? {
            // Exhaustive over what this function can produce: a catch-all
            // would hand a status added later a verdict nobody chose for it.
            let (pending_status, kind, dedupe) = match new_status {
                "success" => ("executed", "ReviewExecuted", "reconciled-executed"),
                "reverted" => ("failed", "ReviewFailed", "reconciled-failed"),
                "lost" => ("dropped", "ReviewDropped", "reconciled-lost"),
                other => {
                    debug_assert!(false, "unmapped reconciled status `{other}`");
                    ("unresolved", "ReviewUnresolved", "reconciled-unresolved")
                }
            };
            if p.status != pending_status {
                guard.set_pending_status(&ex.idempotency_key, pending_status, None)?;
                let mut ev = serde_json::json!({
                    "reconciled": true,
                    "tx_hash": ex.tx_hash,
                    "new_status": pending_status,
                });
                if pending_status == "dropped" {
                    ev["remediation"] = serde_json::Value::String(DROPPED_TX_REMEDIATION.into());
                }
                let _ = guard.record_review_event(
                    machine,
                    &ex.idempotency_key,
                    kind,
                    dedupe,
                    "system",
                    ev,
                    now_unix,
                );
            }
        }
        changed += 1;
    }
    Ok(changed)
}

#[cfg(test)]
mod budget_tests {
    use super::*;
    use crate::broadcast_outcome::ReceiptProbe;
    use crate::indexer::{ExecutionRow, SpendRow};

    /// Submit → drop → budget restored + event row.
    #[test]
    fn dropped_execution_releases_its_charge() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        let now = 1_000_000;

        // A deployment charged 300 at submission, then the tx dropped.
        store
            .lock()
            .unwrap()
            .record_spend(&SpendRow {
                machine: "m".into(),
                ts_unix: now,
                kind: "increase".into(),
                notional_raw: "300000000".into(),
                ref_id: "key-1".into(),
                recipient: None,
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .insert_execution(&ExecutionRow {
                idempotency_key: "key-1".into(),
                machine: "m".into(),
                initiator: "agent".into(),
                sim_receipt_id: "sim".into(),
                tx_hash: Some("0xdead".into()),
                status: "dropped".into(),
                gas_used: None,
                block: None,
                decoded_events_json: "[]".into(),
                result_json: "{}".into(),
                ts_unix: now,
                policy_json: None,
            })
            .unwrap();

        // Too fresh + still unknown → untouched.
        let n = reconcile_dropped_budget(&store, "m", now + 60, 1_800, |_| ReceiptProbe::Absent)
            .unwrap();
        assert_eq!(n, 0);

        // Past the lost window and still unknown → charge released + event.
        let n = reconcile_dropped_budget(&store, "m", now + 3_600, 1_800, |_| ReceiptProbe::Absent)
            .unwrap();
        assert_eq!(n, 1);
        let g = store.lock().unwrap();
        let spends = g.spends_since("m", 0).unwrap();
        let charged: i128 = spends
            .iter()
            .map(|s| {
                let v: i128 = s.notional_raw.parse().unwrap();
                if s.kind == "release" { -v } else { v }
            })
            .sum();
        assert_eq!(charged, 0, "budget must be restored: {spends:?}");
        assert_eq!(g.get_execution("key-1").unwrap().unwrap().status, "lost");
        let events = g.events_between("m", 0, u64::MAX, 100).unwrap();
        assert!(
            events.iter().any(|e| e.kind == "BudgetReconciled"),
            "event row required"
        );

        // Idempotent: a second pass finds nothing dropped, releases nothing.
        drop(g);
        let n = reconcile_dropped_budget(&store, "m", now + 7_200, 1_800, |_| ReceiptProbe::Absent)
            .unwrap();
        assert_eq!(n, 0);
    }

    /// `lost` releases the budget charge and declares the transaction gone,
    /// so it needs the chain's word for it: a receipt read that fails never
    /// ages into `lost`.
    #[test]
    fn an_unreadable_receipt_never_ages_into_lost() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        let now = 1_700_000_000i64;
        {
            let g = store.lock().unwrap();
            g.record_spend(&SpendRow {
                machine: "m".into(),
                ts_unix: now,
                kind: "increase".into(),
                notional_raw: "300000000".into(),
                ref_id: "unreadable-1".into(),
                recipient: None,
            })
            .unwrap();
            g.insert_execution(&ExecutionRow {
                idempotency_key: "unreadable-1".into(),
                machine: "m".into(),
                initiator: "agent".into(),
                sim_receipt_id: "sim".into(),
                tx_hash: Some("0xfeed".into()),
                status: "unknown_broadcast".into(),
                gas_used: None,
                block: None,
                decoded_events_json: "[]".into(),
                result_json: "{}".into(),
                ts_unix: now,
                policy_json: None,
            })
            .unwrap();
        }

        // Long past the lost window, and the chain was never successfully read.
        let n = reconcile_dropped_budget(&store, "m", now + 86_400, 1_800, |_| {
            ReceiptProbe::Unreadable
        })
        .unwrap();
        assert_eq!(n, 0, "an unread chain must settle nothing");

        let g = store.lock().unwrap();
        assert_eq!(
            g.get_execution("unreadable-1").unwrap().unwrap().status,
            "unknown_broadcast",
            "the row must stay unresolved rather than acquire a verdict nobody established"
        );
        let spends = g.spends_since("m", 0).unwrap();
        let charged: i128 = spends
            .iter()
            .map(|s| {
                let v: i128 = s.notional_raw.parse().unwrap();
                if s.kind == "release" { -v } else { v }
            })
            .sum();
        assert_eq!(
            charged, 300_000_000,
            "the charge must stay held while the outcome is unknown: {spends:?}"
        );
        drop(g);

        // The same row, same age, with a chain that ANSWERED must resolve;
        // otherwise the check above would pass by concluding nothing.
        let n =
            reconcile_dropped_budget(&store, "m", now + 86_400, 1_800, |_| ReceiptProbe::Absent)
                .unwrap();
        assert_eq!(n, 1, "a clean empty read past the window still settles");
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_execution("unreadable-1")
                .unwrap()
                .unwrap()
                .status,
            "lost"
        );
    }

    /// The new statuses must be ON the reconcile work list: a query keyed on
    /// the literal `'dropped'` would stop seeing them.
    #[test]
    fn an_unknown_broadcast_is_on_the_reconcile_work_list() {
        let dir = tempfile::tempdir().unwrap();
        let store = IndexerStore::open(&dir.path().join("t.db")).unwrap();
        for (key, status) in [
            ("a", "dropped"),
            ("b", "unknown_broadcast"),
            ("c", "pending"),
            ("d", "success"),
            ("e", "reverted"),
        ] {
            store
                .insert_execution(&ExecutionRow {
                    idempotency_key: key.into(),
                    machine: "m".into(),
                    initiator: "agent".into(),
                    sim_receipt_id: "sim".into(),
                    tx_hash: Some(format!("0x{key}")),
                    status: status.into(),
                    gas_used: None,
                    block: None,
                    decoded_events_json: "[]".into(),
                    result_json: "{}".into(),
                    ts_unix: 1,
                    policy_json: None,
                })
                .unwrap();
        }
        let mut found: Vec<String> = store
            .unresolved_executions("m")
            .unwrap()
            .into_iter()
            .map(|e| e.idempotency_key)
            .collect();
        found.sort();
        assert_eq!(
            found,
            vec!["a", "b", "c"],
            "settled rows must not be re-read"
        );
    }

    /// A dropped tx that actually mined keeps its charge.
    #[test]
    fn late_landing_tx_keeps_the_charge() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        store
            .lock()
            .unwrap()
            .record_spend(&SpendRow {
                machine: "m".into(),
                ts_unix: 0,
                kind: "swap".into(),
                notional_raw: "5".into(),
                ref_id: "k".into(),
                recipient: None,
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .insert_execution(&ExecutionRow {
                idempotency_key: "k".into(),
                machine: "m".into(),
                initiator: "agent".into(),
                sim_receipt_id: "s".into(),
                tx_hash: Some("0xbeef".into()),
                status: "dropped".into(),
                gas_used: None,
                block: None,
                decoded_events_json: "[]".into(),
                result_json: "{}".into(),
                ts_unix: 0,
                policy_json: None,
            })
            .unwrap();
        reconcile_dropped_budget(&store, "m", 10_000, 1_800, |_| {
            ReceiptProbe::Mined(true, None)
        })
        .unwrap();
        let g = store.lock().unwrap();
        assert_eq!(g.get_execution("k").unwrap().unwrap().status, "success");
        assert!(
            g.spends_since("m", 0)
                .unwrap()
                .iter()
                .all(|s| s.kind != "release")
        );
    }
}
