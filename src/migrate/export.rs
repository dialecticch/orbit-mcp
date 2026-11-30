//! State export: reconstruct the old module's config. Enumerables come from
//! a chunked event scan cross-checked with getters (never trust one source:
//! mappings aren't enumerable; events without getter confirmation can be
//! stale). Where the chain exposes NEITHER events NOR enumerators (bridge
//! recipients, per-bridge loss caps, guardians on deployments without
//! guardian events), candidates come from config + installed packages and
//! are point-verified with getters — recorded per entry via `source`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use alloy::{
    primitives::Address,
    providers::Provider,
    rpc::types::{Filter, Log},
    sol_types::SolEvent,
};

use crate::{
    Error, Result,
    chain::{
        RootProvider,
        module::{IMakinaXModule, IOracleRegistry},
    },
    indexer::{IndexerStore, event_sync::ScanStart},
    instructions::InstructionLibrary,
    packages::registry::InstalledPackage,
    settings::{MachineConfig, Settings},
};

use super::{
    FeedRouteEntry, LossCapEntry, ModuleSnapshot, RecipientEntry, Scalars, SwapperEntry,
    VerifiedCandidate,
};

/// The decoded module events the exporter folds. Order matters (last wins).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleEvent {
    OperatorAdded(Address),
    OperatorRemoved(Address),
    GuardianAdded(Address),
    GuardianRemoved(Address),
    SwapperTargetsSet {
        id: u16,
        approval: Address,
        execution: Address,
    },
    FeedRouteRegistered {
        token: Address,
        feed1: Address,
        feed2: Address,
    },
    FeedRouteCleared {
        token: Address,
    },
}

/// Last-wins fold: a removed operator / cleared route is ABSENT.
#[derive(Debug, Default, Clone)]
pub struct Folded {
    pub operators: BTreeSet<Address>,
    pub guardians: BTreeSet<Address>,
    pub swappers: BTreeMap<u16, (Address, Address)>,
    pub feed_tokens: BTreeSet<Address>,
}

pub fn fold_events(events: &[ModuleEvent]) -> Folded {
    let mut f = Folded::default();
    for e in events {
        match e {
            ModuleEvent::OperatorAdded(a) => {
                f.operators.insert(*a);
            }
            ModuleEvent::OperatorRemoved(a) => {
                f.operators.remove(a);
            }
            ModuleEvent::GuardianAdded(a) => {
                f.guardians.insert(*a);
            }
            ModuleEvent::GuardianRemoved(a) => {
                f.guardians.remove(a);
            }
            ModuleEvent::SwapperTargetsSet {
                id,
                approval,
                execution,
            } => {
                f.swappers.insert(*id, (*approval, *execution));
            }
            ModuleEvent::FeedRouteRegistered { token, .. } => {
                f.feed_tokens.insert(*token);
            }
            ModuleEvent::FeedRouteCleared { token } => {
                f.feed_tokens.remove(token);
            }
        }
    }
    f
}

fn decode(log: &Log) -> Option<ModuleEvent> {
    use IMakinaXModule as M;
    let topic = log.topic0()?;
    if *topic == M::OperatorAdded::SIGNATURE_HASH {
        return log
            .log_decode::<M::OperatorAdded>()
            .ok()
            .map(|e| ModuleEvent::OperatorAdded(e.inner.data.newOperator));
    }
    if *topic == M::OperatorRemoved::SIGNATURE_HASH {
        return log
            .log_decode::<M::OperatorRemoved>()
            .ok()
            .map(|e| ModuleEvent::OperatorRemoved(e.inner.data.operator));
    }
    if *topic == M::GuardianAdded::SIGNATURE_HASH {
        return log
            .log_decode::<M::GuardianAdded>()
            .ok()
            .map(|e| ModuleEvent::GuardianAdded(e.inner.data.guardian));
    }
    if *topic == M::GuardianRemoved::SIGNATURE_HASH {
        return log
            .log_decode::<M::GuardianRemoved>()
            .ok()
            .map(|e| ModuleEvent::GuardianRemoved(e.inner.data.guardian));
    }
    if *topic == M::SwapperTargetsSet::SIGNATURE_HASH {
        return log.log_decode::<M::SwapperTargetsSet>().ok().map(|e| {
            let d = e.inner.data;
            ModuleEvent::SwapperTargetsSet {
                id: d.swapperId,
                approval: d.approvalTarget,
                execution: d.executionTarget,
            }
        });
    }
    if *topic == M::FeedRouteRegistered::SIGNATURE_HASH {
        return log.log_decode::<M::FeedRouteRegistered>().ok().map(|e| {
            let d = e.inner.data;
            ModuleEvent::FeedRouteRegistered {
                token: d.token,
                feed1: d.feed1,
                feed2: d.feed2,
            }
        });
    }
    if *topic == M::FeedRouteCleared::SIGNATURE_HASH {
        return log.log_decode::<M::FeedRouteCleared>().ok().map(|e| {
            ModuleEvent::FeedRouteCleared {
                token: e.inner.data.token,
            }
        });
    }
    None
}

/// Politeness pacing between successful chunks on shared/free RPCs.
const CHUNK_PACING: std::time::Duration = std::time::Duration::from_millis(100);

/// Chunked module-event scan: halves the chunk on range errors down to 10, backs off and
/// retries at the minimum, paces politely between chunks. Returns decoded events in block
/// order and the head block scanned.
pub async fn scan_module_events(
    provider: &RootProvider,
    module: Address,
    from_block: u64,
    chunk: u64,
) -> Result<(
    Vec<ModuleEvent>,
    u64,
    BTreeMap<Address, alloy::primitives::B256>,
)> {
    let head = provider
        .get_block_number()
        .await
        .map_err(|e| Error::Rpc(format!("get_block_number: {e}")))?;
    let mut events = Vec::new();
    // token → tx of the LAST FeedRouteRegistered (staleness recovery source).
    let mut route_txs: BTreeMap<Address, alloy::primitives::B256> = BTreeMap::new();
    let mut from = from_block;
    let mut chunk = chunk.max(1);
    let mut attempts = 0u32;
    while from <= head {
        let to = (from + chunk - 1).min(head);
        let filter = Filter::new().address(module).from_block(from).to_block(to);
        match provider.get_logs(&filter).await {
            Ok(logs) => {
                attempts = 0;
                for log in &logs {
                    if let Some(ev) = decode(log) {
                        if let (ModuleEvent::FeedRouteRegistered { token, .. }, Some(tx)) =
                            (&ev, log.transaction_hash)
                        {
                            route_txs.insert(*token, tx);
                        }
                        events.push(ev);
                    }
                }
                from = to + 1;
                // No pacing after the final chunk.
                if from <= head {
                    tokio::time::sleep(CHUNK_PACING).await;
                }
            }
            Err(e) => {
                if chunk > 10 {
                    chunk = (chunk / 2).max(10);
                    tracing::warn!(error = %e, chunk, "migration scan: get_logs failed; halving chunk");
                    continue;
                }
                attempts += 1;
                if attempts <= 5 {
                    let wait = std::time::Duration::from_secs(1 << attempts.min(4));
                    tokio::time::sleep(wait).await;
                    continue;
                }
                return Err(Error::Rpc(format!(
                    "migration scan: get_logs [{from}, {to}] after {} retries: {e}",
                    attempts - 1
                )));
            }
        }
    }
    Ok((events, head, route_txs))
}

/// Recover the exact staleness thresholds from a historical transaction's input: a direct
/// `setFeedRoute` call, a Safe `execTransaction` wrapping one, or wrapping a MultiSend batch
/// containing one. Returns `(staleness1, staleness2)` for the matching token.
pub fn decode_staleness_from_input(
    input: &[u8],
    module: Address,
    token: Address,
) -> Option<(u64, u64)> {
    use crate::chain::module::{IMultiSend, ISafe};
    use alloy::sol_types::SolCall;

    fn direct(data: &[u8], token: Address) -> Option<(u64, u64)> {
        use alloy::sol_types::SolCall;
        if data.len() < 4 || data[..4] != IOracleRegistry::setFeedRouteCall::SELECTOR {
            return None;
        }
        let c = IOracleRegistry::setFeedRouteCall::abi_decode(data).ok()?;
        if c.token != token {
            return None;
        }
        // A uint256 that does not fit u64 is unrepresentable, not u64::MAX: a saturated
        // tolerance would never be stale. Recovering nothing lets the caller report the route
        // as unrecoverable.
        Some((
            u64::try_from(c.stalenessThreshold1).ok()?,
            u64::try_from(c.stalenessThreshold2).ok()?,
        ))
    }

    fn multisend(data: &[u8], module: Address, token: Address) -> Option<(u64, u64)> {
        use alloy::sol_types::SolCall;
        if data.len() < 4 || data[..4] != IMultiSend::multiSendCall::SELECTOR {
            return None;
        }
        let c = IMultiSend::multiSendCall::abi_decode(data).ok()?;
        let txs: &[u8] = c.transactions.as_ref();
        let mut i = 0usize;
        // Packed: {operation u8, to 20B, value 32B, dataLength 32B, data N}.
        while i + 85 <= txs.len() {
            let to = Address::from_slice(&txs[i + 1..i + 21]);
            let len_bytes: [u8; 32] = txs[i + 53..i + 85].try_into().ok()?;
            let len = usize::try_from(alloy::primitives::U256::from_be_bytes(len_bytes))
                .unwrap_or(usize::MAX);
            let start = i + 85;
            let end = start.checked_add(len)?;
            if end > txs.len() {
                return None;
            }
            if to == module
                && let Some(found) = direct(&txs[start..end], token)
            {
                return Some(found);
            }
            i = end;
        }
        None
    }

    // Direct module call?
    if let Some(found) = direct(input, token) {
        return Some(found);
    }
    // Safe execTransaction wrapper?
    if input.len() >= 4 && input[..4] == ISafe::execTransactionCall::SELECTOR {
        let c = ISafe::execTransactionCall::abi_decode(input).ok()?;
        let inner: &[u8] = c.data.as_ref();
        if c.to == module
            && let Some(found) = direct(inner, token)
        {
            return Some(found);
        }
        // operation 1 = delegatecall (MultiSend batches).
        if let Some(found) = multisend(inner, module, token) {
            return Some(found);
        }
    }
    None
}

/// Fetch a historical tx and try the calldata recovery.
pub async fn staleness_from_chain(
    provider: &RootProvider,
    module: Address,
    token: Address,
    tx_hash: alloy::primitives::B256,
) -> Option<(u64, u64)> {
    use alloy::consensus::Transaction as _;
    let tx = provider.get_transaction_by_hash(tx_hash).await.ok()??;
    decode_staleness_from_input(tx.input(), module, token)
}

/// Recover feed-route staleness thresholds from installed packages' DECLARED
/// `setFeedRoute` calls (`args = [token, feed1, s1, feed2, s2]`). The chain
/// does not expose them (`getFeedRoute` returns only the two feeds).
pub fn staleness_from_packages(
    token: Address,
    installed: &[InstalledPackage],
    chain_id: u64,
    registry: &crate::bridges::selection::BridgeScope,
) -> Option<(u64, u64, String)> {
    for pkg in installed {
        // Shared parser (packages::FeedRouteArgs).
        for (_, route) in
            crate::packages::FeedRouteArgs::all_declared(&pkg.manifest, chain_id, registry)
        {
            if route.token != token {
                continue;
            }
            return Some((
                route.staleness1_s,
                route.staleness2_s,
                format!("package:{}", pkg.package_id),
            ));
        }
    }
    None
}

/// The bridge ids a module can plausibly carry config for (mirrors `BridgeType` in makina-rs:
/// Across = 1, LayerZero = 2, CctpV2 = 3). Only decides which ids to read; every value comes
/// from a getter.
pub const KNOWN_BRIDGE_IDS: &[u16] = &[1, 2, 3];

/// Bridge recipient/loss-cap candidates (the chain has no events or enumerators for these):
/// machine config `bridge_intents` (recipient precedence as in `setup::requirements::derive`:
/// explicit > dest-chain machine's Safe > own Safe) plus installed packages' `bridges[]`.
pub fn bridge_candidates(
    cfg: &MachineConfig,
    settings: &Settings,
    installed: &[InstalledPackage],
    chain_id: u64,
    registry: &crate::bridges::selection::BridgeScope,
) -> (Vec<(u64, Address, String)>, Vec<(u16, String)>) {
    let mut recipients: Vec<(u64, Address, String)> = Vec::new();
    let mut bridges: Vec<(u16, String)> = Vec::new();
    // Sweep the known bridge-id space first: bridge config is not enumerable on-chain, so
    // candidates derived only from config/manifests would miss a lane declared nowhere
    // locally. Ids beyond it still arrive from config/manifests below.
    for id in KNOWN_BRIDGE_IDS {
        bridges.push((*id, "known bridge-id sweep".into()));
    }
    for bi in &cfg.bridge_intents {
        let Some(dest_chain_id) = crate::chain::chain_id_for(&bi.dest_chain) else {
            continue;
        };
        let dest_machine = settings
            .machines
            .values()
            .find(|m| m.chain == bi.dest_chain);
        let recipient = bi
            .recipient
            .or(dest_machine.map(|m| m.safe))
            .unwrap_or(cfg.safe);
        recipients.push((dest_chain_id, recipient, "config".into()));
        bridges.push((bi.bridge_id, "config".into()));
    }
    for pkg in installed {
        for b in crate::bridges::selection::select(&pkg.manifest, registry)
            .bridges
            .iter()
            .filter(|b| b.from_chain == chain_id)
        {
            let id = u16::try_from(b.bridge_id).unwrap_or(u16::MAX);
            if !bridges.iter().any(|(x, _)| *x == id) {
                bridges.push((id, format!("package:{}", pkg.package_id)));
            }
            if !recipients.iter().any(|(c, _, _)| *c == b.to_chain) {
                recipients.push((b.to_chain, cfg.safe, format!("package:{}", pkg.package_id)));
            }
        }
    }
    recipients.sort_by_key(|(c, r, _)| (*c, *r));
    recipients.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    bridges.sort_by_key(|(id, _)| *id);
    bridges.dedup_by(|a, b| a.0 == b.0);
    (recipients, bridges)
}

/// Full export: scalars via getters, enumerables via events→getter verify,
/// non-enumerables via candidates→point-verify, staleness via packages.
pub async fn export(
    provider: &RootProvider,
    settings: &Settings,
    machine: &str,
    cfg: &MachineConfig,
    lib: Option<&InstructionLibrary>,
    installed: &[InstalledPackage],
    store: &Mutex<IndexerStore>,
    now_unix: i64,
) -> Result<(ModuleSnapshot, ScanStart)> {
    let chain_id = crate::chain::chain_id_for(&cfg.chain)
        .ok_or_else(|| Error::Config(format!("unknown chain `{}`", cfg.chain)))?;
    let m = IMakinaXModule::new(cfg.module, provider);
    let oracle = IOracleRegistry::new(cfg.module, provider);
    let registry =
        crate::bridges::selection::BridgeScope::read(provider, &cfg.chain, cfg.module, installed)
            .await;
    let mut gaps: Vec<String> = vec![
        "bridge recipients and per-bridge loss caps have no on-chain events or enumerators — candidates derived from config bridge_intents + installed packages, point-verified with getters; anything configured outside those sources is invisible to this export".into(),
    ];

    // ── scalars (hard getters; cooldowns best-effort) ───────────────────────
    let root = m
        .allowedInstrRoot()
        .call()
        .await
        .map_err(|e| Error::Rpc(format!("allowedInstrRoot: {e}")))?;
    let acct = m
        .accountingCurrency()
        .call()
        .await
        .map_err(|e| Error::Rpc(format!("accountingCurrency: {e}")))?;
    let mode = m
        .operatingMode()
        .call()
        .await
        .map_err(|e| Error::Rpc(format!("operatingMode: {e}")))?;
    let incr = m
        .maxPositionIncreaseLossBps()
        .call()
        .await
        .map_err(|e| Error::Rpc(format!("maxPositionIncreaseLossBps: {e}")))?;
    let decr = m
        .maxPositionDecreaseLossBps()
        .call()
        .await
        .map_err(|e| Error::Rpc(format!("maxPositionDecreaseLossBps: {e}")))?;
    let swap = m
        .maxSwapLossBps()
        .call()
        .await
        .map_err(|e| Error::Rpc(format!("maxSwapLossBps: {e}")))?;
    let paused = m.paused().call().await.unwrap_or(false);
    let suspended = m.suspendedByProvider().call().await.unwrap_or(false);
    let instr_cd = m
        .instrCooldownDuration()
        .call()
        .await
        .ok()
        .map(|v| u64::try_from(v).unwrap_or(u64::MAX));
    let swap_cd = m
        .swapCooldownDuration()
        .call()
        .await
        .ok()
        .map(|v| u64::try_from(v).unwrap_or(u64::MAX));
    let bridge_cd = m
        .bridgeCooldownDuration()
        .call()
        .await
        .ok()
        .map(|v| u64::try_from(v).unwrap_or(u64::MAX));
    if swap_cd.is_none() || bridge_cd.is_none() {
        gaps.push("swap/bridge cooldown getters absent on this deployment (best-effort reads reverted) — those cooldowns are not carried; set them manually on the new module if it supports them".into());
    }

    // ── event scan → fold ───────────────────────────────────────────────────
    // The scan start is resolved before the first `get_logs` (pinned → cached → discovered,
    // else a refusal with the remedy), never silently at genesis. The source is returned so
    // the tool announces it.
    let scan_start = crate::indexer::event_sync::resolve_scan_start(
        provider,
        cfg.module,
        machine,
        cfg.deploy_block,
        store,
    )
    .await?;
    let from_block = scan_start.block;
    let (events, head, route_txs) = scan_module_events(
        provider,
        cfg.module,
        from_block,
        settings.mcp.event_chunk_size,
    )
    .await?;
    let folded = fold_events(&events);

    // ── getter verification of fold survivors ───────────────────────────────
    // Getter-first augmentation: config/rootfile-derived candidates are point-verified with
    // getters even when no event was seen (a too-late deploy_block starves the scan), and
    // getter-only recovery names the scan-window mismatch.
    let scan_gap = |what: &str| {
        format!(
            "{what} is registered on-chain but ABSENT from the event scan (blocks {from_block}+) — {}.deploy_block is likely LATER than the original setup transactions; lower it and re-export for full event provenance",
            crate::settings::SAFE_CONFIG_PATH,
        )
    };
    let mut fold_operators = folded.operators.clone();
    if let Some(op) = cfg.operator_address
        && !fold_operators.contains(&op)
        && m.isOperator(op).call().await.unwrap_or(false)
    {
        fold_operators.insert(op);
        gaps.push(scan_gap(&format!("operator {op:?} (from config)")));
    }
    let mut operators = Vec::new();
    for op in &fold_operators {
        match m.isOperator(*op).call().await {
            Ok(true) => operators.push(*op),
            Ok(false) => gaps.push(format!(
                "operator {op:?}: events said present, isOperator() disagreed — DROPPED (getter wins)"
            )),
            Err(e) => return Err(Error::Rpc(format!("isOperator({op:?}): {e}"))),
        }
    }
    // Guardians: events (if the deployment emits them) ∪ config candidate.
    let mut guardian_candidates: BTreeMap<Address, String> = folded
        .guardians
        .iter()
        .map(|a| (*a, "events".to_string()))
        .collect();
    if let Some(g) = cfg.guardian_address {
        guardian_candidates
            .entry(g)
            .and_modify(|s| *s = "events+config".into())
            .or_insert_with(|| "config".into());
    }
    let mut guardians = Vec::new();
    for (addr, source) in guardian_candidates {
        match m.isGuardian(addr).call().await {
            Ok(true) => guardians.push(VerifiedCandidate {
                address: addr,
                source,
            }),
            Ok(false) => {
                if source.contains("events") {
                    gaps.push(format!(
                        "guardian {addr:?}: events said present, isGuardian() disagreed — DROPPED"
                    ));
                }
            }
            Err(e) => return Err(Error::Rpc(format!("isGuardian({addr:?}): {e}"))),
        }
    }

    let mut swapper_ids: std::collections::BTreeSet<u16> =
        folded.swappers.keys().copied().collect();
    for id in cfg.swappers.values() {
        if !swapper_ids.contains(id) {
            let t = m.getSwapperTargets(*id).call().await;
            if let Ok(t) = t
                && (t.approvalTarget != Address::ZERO || t.executionTarget != Address::ZERO)
            {
                swapper_ids.insert(*id);
                gaps.push(scan_gap(&format!("swapper id {id} (from config)")));
            }
        }
    }
    let mut swappers = Vec::new();
    for id in &swapper_ids {
        let t = m
            .getSwapperTargets(*id)
            .call()
            .await
            .map_err(|e| Error::Rpc(format!("getSwapperTargets({id}): {e}")))?;
        if t.approvalTarget == Address::ZERO && t.executionTarget == Address::ZERO {
            gaps.push(format!(
                "swapper id {id}: events said set, getter returns zero targets — DROPPED"
            ));
            continue;
        }
        swappers.push(SwapperEntry {
            swapper_id: *id,
            approval_target: t.approvalTarget,
            execution_target: t.executionTarget,
        });
    }

    // Route candidates: event-seen tokens ∪ rootfile tokens ∪ accounting
    // currency ∪ package-declared tokens.
    let mut route_tokens: BTreeSet<Address> = folded.feed_tokens.clone();
    let mut candidate_tokens: BTreeSet<Address> = BTreeSet::new();
    if acct != Address::ZERO {
        candidate_tokens.insert(acct);
    }
    if let Some(lib) = lib {
        for a in lib.iter() {
            candidate_tokens.extend(a.instruction.affected_tokens.iter().copied());
            candidate_tokens.extend(a.instruction.position_tokens.iter().copied());
        }
    }
    for pkg in installed {
        if let Some(sect) = pkg.manifest.chain_section(chain_id) {
            for r in &sect.runtime_requirements {
                if r.req_type == "feed_route"
                    && let Some(tok) = r.check.args.first()
                    && let Ok(token) = tok.parse::<Address>()
                {
                    candidate_tokens.insert(token);
                }
            }
        }
    }
    candidate_tokens.remove(&Address::ZERO);
    for token in candidate_tokens {
        if !route_tokens.contains(&token)
            && oracle
                .isFeedRouteRegistered(token)
                .call()
                .await
                .unwrap_or(false)
        {
            route_tokens.insert(token);
            gaps.push(scan_gap(&format!(
                "feed route for {token:?} (from rootfile/config/packages)"
            )));
        }
    }

    let mut feed_routes = Vec::new();
    for token in &route_tokens {
        match oracle.isFeedRouteRegistered(*token).call().await {
            Ok(true) => {}
            Ok(false) => {
                gaps.push(format!(
                    "feed route {token:?}: events said registered, getter disagreed — DROPPED"
                ));
                continue;
            }
            Err(e) => return Err(Error::Rpc(format!("isFeedRouteRegistered({token:?}): {e}"))),
        }
        let r = oracle
            .getFeedRoute(*token)
            .call()
            .await
            .map_err(|e| Error::Rpc(format!("getFeedRoute({token:?}): {e}")))?;
        // Staleness priority: historical on-chain calldata (exact) →
        // package declaration (exact) → default (flagged, CONFIRM).
        let onchain = match route_txs.get(token) {
            Some(tx) => staleness_from_chain(provider, cfg.module, *token, *tx)
                .await
                .map(|(s1, s2)| (s1, s2, format!("onchain:{tx:?}"))),
            None => None,
        };
        // A price-staleness tolerance is the curator's decision and the module's to enforce;
        // when neither calldata nor a package declares one, name the gap and stop rather than
        // invent a value.
        let (s1, s2, source) = match onchain
            .or_else(|| staleness_from_packages(*token, installed, chain_id, &registry))
        {
            Some(v) => v,
            None => {
                return Err(Error::Config(format!(
                    "feed route for token {token:?}: no staleness tolerance is recoverable. \
                     `getFeedRoute` does not expose it, no historical `setFeedRoute` call was \
                     found for this module, and no installed package declares one. The \
                     tolerance is the curator's declaration — Orbit will not invent it, \
                     because the value would end up in an owner batch as though someone had \
                     chosen it.\n\
                     \x20 Resolve it by one of: install the package that declares this route; \
                     supply the original `setFeedRoute` transaction so it can be decoded; or \
                     have the curator state the tolerance and register the route directly."
                )));
            }
        };
        feed_routes.push(FeedRouteEntry {
            token: *token,
            feed1: r.feed1,
            feed2: r.feed2,
            staleness1_s: s1,
            staleness2_s: if r.feed2 == Address::ZERO { 0 } else { s2 },
            staleness_source: source,
        });
    }

    // ── non-enumerables: candidates → point getters ─────────────────────────
    let (rec_candidates, bridge_ids) =
        bridge_candidates(cfg, settings, installed, chain_id, &registry);
    let mut bridge_recipients = Vec::new();
    for (dest_chain_id, recipient, source) in rec_candidates {
        match m
            .isWhitelistedRecipient(alloy::primitives::U256::from(dest_chain_id), recipient)
            .call()
            .await
        {
            Ok(true) => bridge_recipients.push(RecipientEntry {
                dest_chain_id,
                recipient,
                source,
            }),
            Ok(false) => {}
            Err(_) => {} // older deployments: getter may revert — candidate simply unverifiable
        }
    }
    let mut bridge_loss_caps = Vec::new();
    for (bridge_id, source) in bridge_ids {
        if let Ok(bps) = m.getMaxBridgeLossBps(bridge_id).call().await {
            let bps = u64::try_from(bps).unwrap_or(u64::MAX);
            if bps > 0 {
                bridge_loss_caps.push(LossCapEntry {
                    bridge_id,
                    bps,
                    source,
                });
            }
        }
    }

    // ── package/rootfile context enrichment ─────────────────────────────────
    let mut package_gaps = Vec::new();
    for pkg in installed {
        let Some(sect) = pkg.manifest.chain_section(chain_id) else {
            continue;
        };
        for r in &sect.runtime_requirements {
            if r.req_type == "feed_route"
                && let Some(tok) = r.check.args.first()
                && let Ok(token) = tok.parse::<Address>()
                && !feed_routes.iter().any(|f| f.token == token)
            {
                package_gaps.push(format!(
                    "package {} requires a feed route for {token:?} that the OLD module never had — a migration is a good moment to fix this (verify_setup carries the exact set-call)",
                    pkg.package_id
                ));
            }
        }
    }
    if let Some(lib) = lib {
        // Position tokens are valued through their accounting instruction — only affected
        // tokens warrant a missing-feed note.
        for token in crate::instructions::feed_required_tokens(lib.iter()) {
            if !feed_routes.iter().any(|f| f.token == token) {
                package_gaps.push(format!(
                    "rootfile touches {token:?} but the OLD module has no feed route for it — register one on the new module (verify_setup will flag it)"
                ));
            }
        }
    }

    let snapshot = ModuleSnapshot {
        schema_version: super::SNAPSHOT_SCHEMA.into(),
        machine: machine.to_string(),
        chain: cfg.chain.clone(),
        chain_id,
        module: cfg.module,
        safe: cfg.safe,
        taken_at_unix: now_unix,
        scanned_from_block: from_block,
        scanned_to_block: head,
        scalars: Scalars {
            allowed_instr_root: root,
            accounting_currency: acct,
            operating_mode: mode,
            operating_mode_label: makinax::ext::mode_label(mode),
            max_position_increase_loss_bps: incr.to_string(),
            max_position_decrease_loss_bps: decr.to_string(),
            max_swap_loss_bps: swap.to_string(),
            instr_cooldown_s: instr_cd,
            swap_cooldown_s: swap_cd,
            bridge_cooldown_s: bridge_cd,
            paused,
            suspended_by_provider: suspended,
        },
        operators,
        guardians,
        swappers,
        feed_routes,
        bridge_recipients,
        bridge_loss_caps,
        gaps,
        package_gaps,
    };
    Ok((snapshot, scan_start))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::{registry::InstalledPackage, test_support::*, verify_manifest};

    /// The exporter resolves its scan start through the shared resolver and has no silent
    /// block-zero fallback (asserted over the source, as `export` needs a real node).
    #[test]
    fn the_exporter_resolves_its_scan_start_and_never_defaults_to_genesis() {
        const SRC: &str = include_str!("export.rs");
        let prod = SRC.split("\n#[cfg(test)]").next().unwrap_or(SRC);
        assert!(
            prod.contains("resolve_scan_start("),
            "the exporter must resolve its start through the shared resolver"
        );
        assert!(
            !prod.contains("deploy_block.unwrap_or(0)"),
            "a silent genesis fallback is exactly what this removed — the resolver refuses \
             instead"
        );
    }

    fn a(n: u8) -> Address {
        Address::from([n; 20])
    }

    /// Every config-bearing getter on the module is either replicated by a migration or
    /// deliberately excluded with a stated reason. Asserts over the binding, so a new getter
    /// in `IMakinaXModule` or `IOracleRegistry` fails until classified.
    #[test]
    fn every_module_config_getter_is_replicated_or_deliberately_excluded() {
        // Getter → the owner call that reproduces it on the new module.
        const REPLICATED: &[(&str, &str)] = &[
            ("isOperator", "addOperator"),
            ("isGuardian", "addGuardian"),
            ("getSwapperTargets", "setSwapperTargets"),
            ("getFeedRoute", "setFeedRoute"),
            ("getFeedStaleThreshold", "setFeedRoute"),
            ("isWhitelistedRecipient", "addRecipient"),
            ("getMaxBridgeLossBps", "setMaxBridgeLossBps"),
        ];
        // Getter → why a migration does not reproduce it.
        const NOT_REPLICATED: &[(&str, &str)] = &[
            (
                "allowedInstrRoot",
                "the root is rotated deliberately by compose_root, never carried as config",
            ),
            (
                "accountingCurrency",
                "set at initialize by Makina, not an owner call",
            ),
            (
                "maxPositionIncreaseLossBps",
                "governance-set risk scalar, exported for review only",
            ),
            (
                "maxPositionDecreaseLossBps",
                "governance-set risk scalar, exported for review only",
            ),
            (
                "maxSwapLossBps",
                "governance-set risk scalar, exported for review only",
            ),
            ("swapFeeRate", "governance-set, no owner setter"),
            ("instrCooldownDuration", "governance-set, no owner setter"),
            ("swapCooldownDuration", "governance-set, no owner setter"),
            ("bridgeCooldownDuration", "governance-set, no owner setter"),
            (
                "registry",
                "a pointer to the shared core registry, fixed at deploy — not per-Safe config. Bridge ENCODERS live on that registry, and Makina registers them there",
            ),
            (
                "safe",
                "the module's identity: the Safe it serves, fixed at initialize",
            ),
            (
                "provider",
                "the MakinaX service account, provider-set rather than an owner call",
            ),
            (
                "weirollVm",
                "immutable, fixed at deploy — not per-Safe config",
            ),
            ("operatingMode", "runtime state, not config"),
            ("lockdownMode", "runtime state, not config"),
            (
                "paused",
                "runtime state, and a deliberate one — never carried across",
            ),
            ("suspendedByProvider", "provider-controlled runtime state"),
            (
                "isFeedRouteRegistered",
                "a read over getFeedRoute, which is replicated",
            ),
            ("getPrice", "a price read, not config"),
            ("getReferencePrice", "a price read, not config"),
        ];

        // The binding source lives in makinax's pinned git checkout.
        let src =
            std::fs::read_to_string(crate::dep_sources::makinax_src().join("chain/module.rs"))
                .expect("binding source readable");

        // The two interfaces whose surface a migration is responsible for.
        // ISafe/IERC20/IAggregatorV3 etc. are not module config.
        let mut getters: Vec<String> = Vec::new();
        let mut in_scope = false;
        for line in src.lines() {
            let t = line.trim();
            if t.starts_with("interface ") {
                in_scope = t.contains("IMakinaXModule") || t.contains("IOracleRegistry");
                continue;
            }
            if !in_scope || !t.starts_with("function ") || !t.contains(" view ") {
                continue;
            }
            if let Some(name) = t
                .strip_prefix("function ")
                .and_then(|r| r.split('(').next())
            {
                getters.push(name.to_string());
            }
        }
        assert!(
            getters.len() > 15,
            "the binding scan found only {} getters — the parse broke, and a broken parse here \
             passes vacuously: {getters:?}",
            getters.len()
        );

        let classified: std::collections::BTreeSet<&str> = REPLICATED
            .iter()
            .chain(NOT_REPLICATED.iter())
            .map(|(g, _)| *g)
            .collect();
        // Stale entries: a classified getter no longer on the binding must be removed.
        let scanned: std::collections::BTreeSet<&str> =
            getters.iter().map(String::as_str).collect();
        let stale: Vec<&str> = classified
            .iter()
            .copied()
            .filter(|g| !scanned.contains(g))
            .collect();
        assert!(
            stale.is_empty(),
            "these getters are classified here but no longer exist on the module binding: \
             {stale:?}. Remove them — a stale entry states a decision about something that is \
             not there.",
        );

        let unclassified: Vec<&String> = getters
            .iter()
            .filter(|g| !classified.contains(g.as_str()))
            .collect();
        assert!(
            unclassified.is_empty(),
            "these module getters are neither replicated by a migration nor explicitly excluded: \
             {unclassified:?}. Decide what a migration does with each and record it here — the \
             bridge loss cap was lost precisely because nothing forced this decision.",
        );

        // And the replicated ones must actually be emitted by the batch
        // renderer, or the mapping above is a claim with nothing behind it.
        let batch_src =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/migrate/batch.rs"))
                .expect("batch source readable");
        for (getter, setter) in REPLICATED {
            assert!(
                batch_src.contains(setter),
                "`{getter}` is listed as replicated via `{setter}`, but the migration batch never \
                 renders `{setter}`",
            );
        }
    }

    /// No staleness tolerance is ever invented. Asserted over the source, since the defect is
    /// an absence.
    #[test]
    fn no_staleness_tolerance_is_ever_invented() {
        let full = include_str!("export.rs");
        // Production half only; the needle is assembled so the literal never appears in the file.
        let src = full.split("#[cfg(test)]").next().unwrap_or(full);
        let sentinel = format!("default_{}", "unverified");
        let sentinel_uses: Vec<&str> = src
            .lines()
            .filter(|l| l.contains(&sentinel))
            .filter(|l| !l.trim_start().starts_with("//") && !l.trim_start().starts_with("///"))
            .collect();
        assert!(
            sentinel_uses.is_empty(),
            "an invented-tolerance path is back: {sentinel_uses:?}"
        );
        // And the recovery chain must END in a refusal, not a value.
        assert!(
            src.contains("no staleness tolerance is recoverable"),
            "the missing-tolerance path must be a NAMED ERROR naming the token and the ways \
             to resolve it"
        );
        assert!(
            !src.contains("unwrap_or((3600"),
            "the 3600s default is back"
        );
    }

    #[test]
    fn fold_removed_operator_absent() {
        let events = vec![
            ModuleEvent::OperatorAdded(a(1)),
            ModuleEvent::OperatorAdded(a(2)),
            ModuleEvent::OperatorRemoved(a(1)),
        ];
        let f = fold_events(&events);
        assert!(
            !f.operators.contains(&a(1)),
            "removed operator must NOT be present"
        );
        assert!(f.operators.contains(&a(2)));
    }

    #[test]
    fn fold_cleared_feed_route_absent_and_readd_wins() {
        let t = a(9);
        let f = fold_events(&[
            ModuleEvent::FeedRouteRegistered {
                token: t,
                feed1: a(1),
                feed2: Address::ZERO,
            },
            ModuleEvent::FeedRouteCleared { token: t },
        ]);
        assert!(
            !f.feed_tokens.contains(&t),
            "cleared route must NOT be present"
        );
        let f = fold_events(&[
            ModuleEvent::FeedRouteRegistered {
                token: t,
                feed1: a(1),
                feed2: Address::ZERO,
            },
            ModuleEvent::FeedRouteCleared { token: t },
            ModuleEvent::FeedRouteRegistered {
                token: t,
                feed1: a(2),
                feed2: Address::ZERO,
            },
        ]);
        assert!(
            f.feed_tokens.contains(&t),
            "re-registration after clear wins"
        );
    }

    #[test]
    fn fold_last_swapper_set_wins() {
        let f = fold_events(&[
            ModuleEvent::SwapperTargetsSet {
                id: 1,
                approval: a(1),
                execution: a(1),
            },
            ModuleEvent::SwapperTargetsSet {
                id: 1,
                approval: a(2),
                execution: a(3),
            },
        ]);
        assert_eq!(f.swappers[&1], (a(2), a(3)));
    }

    // ── staleness calldata archaeology ──────────────────────────────────────

    fn set_route_calldata(token: Address, s1: u64, s2: u64) -> Vec<u8> {
        use alloy::sol_types::SolCall;
        crate::chain::module::IOracleRegistry::setFeedRouteCall {
            token,
            feed1: a(0xF1),
            stalenessThreshold1: alloy::primitives::U256::from(s1),
            feed2: Address::ZERO,
            stalenessThreshold2: alloy::primitives::U256::from(s2),
        }
        .abi_encode()
    }

    fn exec_tx_calldata(to: Address, operation: u8, data: Vec<u8>) -> Vec<u8> {
        use alloy::sol_types::SolCall;
        crate::chain::module::ISafe::execTransactionCall {
            to,
            value: alloy::primitives::U256::ZERO,
            data: data.into(),
            operation,
            safeTxGas: alloy::primitives::U256::ZERO,
            baseGas: alloy::primitives::U256::ZERO,
            gasPrice: alloy::primitives::U256::ZERO,
            gasToken: Address::ZERO,
            refundReceiver: Address::ZERO,
            signatures: alloy::primitives::Bytes::new(),
        }
        .abi_encode()
    }

    #[test]
    fn staleness_recovered_from_direct_and_wrapped_calldata() {
        let module = a(0xAB);
        let token = a(0x42);
        // 1) direct module call
        let direct = set_route_calldata(token, 1800, 0);
        assert_eq!(
            decode_staleness_from_input(&direct, module, token),
            Some((1800, 0))
        );
        // wrong token → None
        assert_eq!(decode_staleness_from_input(&direct, module, a(0x43)), None);
        // 2) Safe execTransaction wrapping the call
        let wrapped = exec_tx_calldata(module, 0, set_route_calldata(token, 87000, 3600));
        assert_eq!(
            decode_staleness_from_input(&wrapped, module, token),
            Some((87000, 3600))
        );
        // 3) Safe execTransaction → MultiSend batch containing it
        use alloy::sol_types::SolCall;
        let inner = set_route_calldata(token, 900, 0);
        let mut packed: Vec<u8> = Vec::new();
        // a leading unrelated entry (different target)
        let noise = vec![0xde, 0xad, 0xbe, 0xef];
        for (to, data) in [(a(0x99), noise), (module, inner)] {
            packed.push(0u8);
            packed.extend_from_slice(to.as_slice());
            packed.extend_from_slice(&[0u8; 32]);
            let mut len = [0u8; 32];
            len[24..].copy_from_slice(&(data.len() as u64).to_be_bytes());
            packed.extend_from_slice(&len);
            packed.extend_from_slice(&data);
        }
        let ms = crate::chain::module::IMultiSend::multiSendCall {
            transactions: packed.into(),
        }
        .abi_encode();
        let batched = exec_tx_calldata(a(0x77) /*multisend lib*/, 1, ms);
        assert_eq!(
            decode_staleness_from_input(&batched, module, token),
            Some((900, 0))
        );
    }

    fn installed_usd() -> InstalledPackage {
        let mut v = demo_manifest("dialectic/usd-yield", None);
        sign_manifest(&mut v, VECTORS_KEY);
        let m = verify_manifest(&v).unwrap();
        InstalledPackage {
            package_id: m.package_id.clone(),
            version: m.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest: m,
            content_hash: None,
            signed_manifest: None,
        }
    }

    #[test]
    fn staleness_recovered_from_package_declaration() {
        // demo_manifest declares setFeedRoute(USDC, 0x…fed, 3600, 0x0, 0).
        let usdc: Address = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
            .parse()
            .unwrap();
        let (s1, s2, source) = staleness_from_packages(
            usdc,
            &[installed_usd()],
            8453,
            &crate::bridges::selection::BridgeScope::Published,
        )
        .expect("recovered");
        assert_eq!((s1, s2), (3600, 0));
        assert_eq!(source, "package:dialectic/usd-yield");
        assert!(
            staleness_from_packages(
                a(7),
                &[installed_usd()],
                8453,
                &crate::bridges::selection::BridgeScope::Published
            )
            .is_none()
        );
        assert!(
            staleness_from_packages(
                usdc,
                &[installed_usd()],
                1,
                &crate::bridges::selection::BridgeScope::Published
            )
            .is_none()
        );
    }
}
