//! Discovery of CCTP burns that the ledger has no row for.
//!
//! Reads the source chain rather than the ledger. A burn can reach the ledger from the
//! pipeline and from this scan under different row ids, so every creation here is gated on
//! `operations_by_tx_hash` finding nothing at any status. The escalation timer is anchored
//! to the burn block, never to discovery time.

use std::sync::{Arc, Mutex};

use alloy::{
    primitives::{Address, U256},
    providers::Provider,
    rpc::types::Filter,
    sol_types::SolEvent,
};

use crate::{
    bridges::{BridgeKind, BridgeState, PendingBridge},
    chain::Providers,
    indexer::{IndexerStore, store::OperationRow},
    settings::{MachineConfig, Settings},
};

// `DepositForBurn` as CCTP v2 emits it. It carries no nonce; the correlation key at
// discovery is the source transaction hash, which Iris's messages endpoint also takes.
alloy::sol! {
    event DepositForBurn(
        address indexed burnToken,
        uint256 amount,
        address indexed depositor,
        bytes32 mintRecipient,
        uint32 destinationDomain,
        bytes32 destinationTokenMessenger,
        bytes32 destinationCaller,
        uint256 maxFee,
        uint32 indexed minFinalityThreshold,
        bytes hookData
    );
}

/// How far back a wallet without a cursor is searched, by the blocks' own timestamps. The search for
/// new burns starts at the newest block; the older part is read after it in each round, newest first
/// ([`older_pass`]), so a new burn waits for at most one such pass and not for all of them.
///
/// A burn older than this and unknown to the ledger is not discovered automatically.
pub const OLDER_SEARCH_SECONDS: u64 = 7 * 24 * 60 * 60;

/// Whether a ledger row was written by this search, not by a send.
pub(crate) fn is_discovered(op_id: &str) -> bool {
    op_id.starts_with("cctp-discovered:")
}

/// The checkpoint key for this scan. A synthetic key in the `checkpoints` table, so
/// it cannot collide with the event indexer's own per-machine cursor.
pub fn cursor_key(machine: &str) -> String {
    format!("{machine}:cctp_burn_scan")
}

/// A burn found on-chain that the ledger has no row for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredBurn {
    pub source_tx: String,
    pub block: u64,
    pub log_index: u64,
    /// The BLOCK's timestamp — what the escalation clock is anchored to.
    pub burn_unix: i64,
    pub amount: U256,
    pub burn_token: Address,
    pub mint_recipient: Address,
    pub destination_domain: u32,
    pub max_fee: U256,
    pub depositor: Address,
}

impl DiscoveredBurn {
    /// The row id. Derived from the burn log so a second discovery pass is a no-op
    /// even if the cursor were lost.
    pub fn op_id(&self) -> String {
        format!(
            "cctp-discovered:{}:{}",
            self.source_tx.to_lowercase(),
            self.log_index
        )
    }

    /// The ledger row for this burn, anchored to the burn block.
    pub fn to_pending(&self, source_chain: &str, dest_chain: &str) -> PendingBridge {
        self.to_pending_with_route(source_chain, dest_chain, None)
    }

    /// The row the search writes. It says from its first write that the destination hasn't been
    /// asked yet ([`super::FOUND_LATER_UNCHECKED`]).
    pub fn to_pending_with_route(
        &self,
        source_chain: &str,
        dest_chain: &str,
        route: Option<super::metadata::Route>,
    ) -> PendingBridge {
        PendingBridge {
            settled_by: Some(super::FOUND_LATER_UNCHECKED.into()),
            ..self.record(source_chain, dest_chain, route)
        }
    }

    /// The record of this burn alone, as a send of Orbit's own has it.
    pub(super) fn record(
        &self,
        source_chain: &str,
        dest_chain: &str,
        mut route: Option<super::metadata::Route>,
    ) -> PendingBridge {
        if let Some(route) = route.as_mut() {
            route.message_sender = Some(self.depositor);
        }
        // `min_output_amount = amount - maxFee` reproduces the encoder's relation, so tracking
        // derives the path the chain took rather than assuming self-claim.
        let min_output = self.amount.saturating_sub(self.max_fee);
        PendingBridge {
            bridge: BridgeKind::CctpV2.label().to_string(),
            bridge_id: BridgeKind::CctpV2.id(),
            source_chain: source_chain.to_string(),
            dest_chain: dest_chain.to_string(),
            dest_chain_id: route
                .as_ref()
                .map(|r| r.to_chain)
                .or_else(|| crate::chain::chain_id_for(dest_chain))
                .unwrap_or(0),
            input_token: format!("{:?}", self.burn_token),
            // Destination token comes from the signed deployment snapshot.
            output_token: route
                .as_ref()
                .map(|r| format!("{:?}", r.destination.usdc))
                .unwrap_or_default(),
            input_amount: self.amount.to_string(),
            min_output_amount: min_output.to_string(),
            output_amount: min_output.to_string(),
            // From the event, so settlement matching has the fact rather than a fallback.
            recipient: format!("{:?}", self.mint_recipient),
            deposit_id: None,
            source_tx: Some(self.source_tx.clone()),
            sent_block: Some(self.block),
            // Anchored to the burn block.
            sent_unix: self.burn_unix,
            fill_deadline_unix: None,
            state: BridgeState::Sent,
            received_tx: None,
            received_amount: None,
            shortfall: None,
            timeout_notified: false,
            dest_scan_from: None,
            dest_scan_window: None,
            refund_scan_from: None,
            dest_scanned_unix: None,
            tracking: None,
            claim_tx: None,
            claim_submitted_unix: None,
            attestation_status: None,
            escalation_notified: false,
            forward_state: None,
            cctp_route: route,
            settled_by: None,
        }
    }
}

/// Whether this burn is already in the ledger from either creation path.
///
/// Correlated on the broadcast hash because the two paths do not share a row id.
pub fn already_recorded(existing: &[OperationRow], source_tx: &str) -> bool {
    existing.iter().any(|op| {
        op.tx_hash
            .as_deref()
            .is_some_and(|h| h.eq_ignore_ascii_case(source_tx))
    })
}

/// Match each recorded row at most once within a scan. One transaction can
/// contain several burns, including several burns with the same amounts.
fn recorded_burn(
    existing: &[OperationRow],
    burn: &DiscoveredBurn,
    source_chain: &str,
    routes: &[super::metadata::Route],
    consumed: &mut std::collections::HashSet<String>,
) -> bool {
    if existing.iter().any(|op| op.id == burn.op_id()) {
        return true;
    }
    for op in existing {
        if consumed.contains(&op.id)
            || op.kind != "bridge"
            || !op
                .tx_hash
                .as_deref()
                .is_some_and(|h| h.eq_ignore_ascii_case(&burn.source_tx))
        {
            continue;
        }
        // Discovery rows with a different log index never stand in for this log.
        if op.id.starts_with("cctp-discovered:")
            && op.id != format!("cctp-discovered:{}", burn.source_tx.to_lowercase())
        {
            continue;
        }
        if let Ok(p) = serde_json::from_str::<PendingBridge>(&op.detail_json) {
            let domain = p
                .cctp_route
                .as_ref()
                .map(|r| r.destination.domain)
                .or_else(|| {
                    routes
                        .iter()
                        .find(|r| r.to_chain == p.dest_chain_id)
                        .map(|r| r.destination.domain)
                });
            if p.bridge_id != 3
                || p.source_chain != source_chain
                || p.input_token.parse::<Address>().ok() != Some(burn.burn_token)
                || p.recipient.parse::<Address>().ok() != Some(burn.mint_recipient)
                || p.input_amount.parse::<U256>().ok() != Some(burn.amount)
                || p.min_output_amount.parse::<U256>().ok() != burn.amount.checked_sub(burn.max_fee)
                || domain != Some(burn.destination_domain)
            {
                continue;
            }
        }
        // Legacy send-unconfirmed records can lack a pending payload. Correlate
        // one such bridge row, never suppress the entire transaction's other logs.
        consumed.insert(op.id.clone());
        return true;
    }
    false
}

/// Scans one chain for burns from this machine's module that the ledger has no row
/// for, oldest-first, plus the block the scan got through cleanly.
///
/// Does not advance the cursor: the caller does that only after the rows are durable.
/// Endpoint sets whose CCTP deployment facts answered as signed, in this process.
/// A changed endpoint set or deployment is checked again; a failed check is not remembered.
static VERIFIED_ENDPOINTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<String>>,
> = std::sync::LazyLock::new(Default::default);

pub(crate) fn verified_key(
    chain: u64,
    endpoints: &[String],
    d: &super::metadata::Deployment,
) -> String {
    format!(
        "{chain}|{}|{}|{:?}|{:?}|{:?}",
        endpoints.join(","),
        d.domain,
        d.usdc,
        d.token_messenger,
        d.message_transmitter
    )
}

pub(crate) fn endpoint_verified(key: &str) -> bool {
    VERIFIED_ENDPOINTS.lock().is_ok_and(|set| set.contains(key))
}

pub(crate) fn remember_verified(key: String) {
    if let Ok(mut set) = VERIFIED_ENDPOINTS.lock() {
        set.insert(key);
    }
}

pub async fn scan(
    machine: &str,
    cfg: &MachineConfig,
    store: &Arc<Mutex<IndexerStore>>,
    providers: &Providers,
    settings: &Settings,
    deployment: &super::metadata::Deployment,
) -> (Vec<DiscoveredBurn>, Option<u64>) {
    let pass = scan_pass(machine, cfg, store, providers, settings, deployment).await;
    (pass.burns, pass.scanned_to)
}

/// One discovery pass, with what the driver needs to pace the next one.
#[derive(Debug, Default)]
pub(crate) struct ScanPass {
    pub burns: Vec<DiscoveredBurn>,
    /// The block the pass got through cleanly: never below the stored cursor.
    pub scanned_to: Option<u64>,
    /// The pass read every window up to the head it saw.
    pub complete: bool,
    /// The pass moved the cursor forward (or set the first one).
    pub progressed: bool,
}

impl ScanPass {
    /// A pass that read nothing new: the driver backs off before asking
    /// the same window again.
    pub(crate) fn failed(&self) -> bool {
        !self.complete && !self.progressed
    }
}

pub(crate) async fn scan_pass(
    machine: &str,
    cfg: &MachineConfig,
    store: &Arc<Mutex<IndexerStore>>,
    providers: &Providers,
    settings: &Settings,
    deployment: &super::metadata::Deployment,
) -> ScanPass {
    let cursor_from = store
        .lock()
        .unwrap()
        .checkpoint(&cursor_key(machine))
        .ok()
        .flatten();
    let (mut burns, reached, mut complete) = scan_windows(
        machine,
        cfg,
        store,
        providers,
        settings,
        deployment,
        cursor_from,
    )
    .await;
    burns.sort_by_key(|b| b.block);
    // The stored cursor is the floor: a failed window never moves it back.
    let mut scanned_to = match (reached, cursor_from) {
        (Some(r), Some(c)) => Some(r.max(c)),
        (None, Some(c)) => Some(c),
        (r, None) => r,
    };
    // Without the older search the first position would leave the blocks before it unread for good.
    if let (Some(first), None) = (scanned_to, cursor_from)
        && let Err(error) = start_first(&store.lock().unwrap(), machine, first)
    {
        tracing::warn!(machine, %error, "cctp discovery: the older search could not be saved; starting over next time");
        scanned_to = None;
        complete = false;
    }
    let progressed = match (scanned_to, cursor_from) {
        (Some(s), Some(c)) => s > c,
        (Some(_), None) => true,
        (None, _) => false,
    };
    ScanPass {
        burns,
        scanned_to,
        complete,
        progressed,
    }
}

/// The windows of one pass: the burns seen, the last block read cleanly
/// (before the stored-cursor floor is applied), and whether the head was
/// reached without a failure.
async fn scan_windows(
    machine: &str,
    cfg: &MachineConfig,
    store: &Arc<Mutex<IndexerStore>>,
    providers: &Providers,
    settings: &Settings,
    deployment: &super::metadata::Deployment,
    cursor_from: Option<u64>,
) -> (Vec<DiscoveredBurn>, Option<u64>, bool) {
    let Ok(provider) = providers.get(&cfg.chain) else {
        return (Vec::new(), None, false);
    };
    let Some(chain) = crate::chain::chain_id_for(&cfg.chain) else {
        return (Vec::new(), None, false);
    };
    // The deployment's fixed facts (code at its three contracts, domain, version,
    // transmitter, USDC decimals) are checked once per endpoint set; later passes only ask
    // for the head.
    let key = verified_key(
        chain,
        providers.endpoints(&cfg.chain).unwrap_or(&[]),
        deployment,
    );
    let head = if endpoint_verified(&key) {
        match alloy::providers::Provider::get_block_number(provider).await {
            Ok(head) => head,
            Err(_) => return (Vec::new(), None, false),
        }
    } else {
        let Ok(head) = super::metadata_rpc::verify_endpoint(provider, chain, deployment).await
        else {
            return (Vec::new(), None, false);
        };
        remember_verified(key);
        head
    };
    let mut cursor = cursor_from.unwrap_or(head).min(head);
    if cursor_from.is_none() {
        tracing::info!(
            machine,
            from = cursor,
            head,
            "cctp discovery: no cursor yet — new burns are read from the newest block on, the last 7 \
             days beside it; an older burn unknown to the ledger is NOT discovered automatically"
        );
    }
    let chunk = settings.mcp.event_chunk_size.max(1);
    let mut out: Vec<DiscoveredBurn> = Vec::new();
    let mut consumed = std::collections::HashSet::new();
    let installed = crate::packages::registry::PackageRegistry::new(settings.registry_dir())
        .list(machine)
        .unwrap_or_default();
    let scope =
        super::selection::BridgeScope::read(provider, &cfg.chain, cfg.module, &installed).await;
    let routes = match super::metadata::tracking_routes(settings, machine, &scope) {
        Ok(routes) => routes,
        Err(_) => return (out, None, false),
    };
    let window_key = format!("{}:window", cursor_key(machine));
    let learned_window = store.lock().unwrap().checkpoint(&window_key).ok().flatten();
    let mut scan =
        super::log_scan::Scan::new(learned_window, chunk).on(providers.endpoints(&cfg.chain));
    while let Some(to) = scan.end(cursor, head) {
        let filter = burn_filter(cfg, deployment, cursor, to);
        let logs = match super::log_scan::read(provider, &filter).await {
            Ok(l) => l,
            Err(e) if scan.retry_smaller(&e) => {
                let _ = store
                    .lock()
                    .unwrap()
                    .set_checkpoint(&window_key, scan.window());
                continue;
            }
            // The saved position is older than what this connection keeps: go on at the newest block
            // and leave the blocks in between to the older search, so new burns are found.
            Err(e)
                if cursor_from.is_some_and(|c| c.min(head) == cursor)
                    && !crate::indexer::event_sync::is_transient_connection_error(&e)
                    && only_older_is_refused(provider, cfg, deployment, cursor, to, head).await
                    && hand_over(&store.lock().unwrap(), machine, cursor, head).is_ok() =>
            {
                tracing::info!(
                    machine,
                    from = cursor,
                    head,
                    "cctp discovery: the connection refuses the saved position; the blocks from there on are read beside the new ones"
                );
                cursor = head;
                continue;
            }
            // Never advance the cursor past a window that failed to read.
            Err(e) => {
                tracing::warn!(machine, from = cursor, to, error = %e, "cctp discovery: getLogs failed; reporting only the windows read cleanly");
                let _ = store
                    .lock()
                    .unwrap()
                    .set_checkpoint(&window_key, scan.window_after(&e));
                // `cursor - 1` is the last block actually read (the caller
                // never lets it fall below the stored cursor).
                return (out, cursor.checked_sub(1), false);
            }
        };
        if scan.answered() {
            let _ = store
                .lock()
                .unwrap()
                .set_checkpoint(&window_key, scan.window());
        }
        if let Err(unread) =
            take_burns(provider, cfg, store, &routes, logs, &mut consumed, &mut out).await
        {
            return (out, unread.unwrap_or(cursor).checked_sub(1), false);
        }
        if to == head {
            return (out, Some(to), true);
        }
        cursor = to + 1;
    }
    // The pass budget ran out (or there was nothing past the cursor).
    let complete = cursor > head;
    (out, cursor.checked_sub(1), complete)
}

/// The burns whose depositor is the module, this Safe's and nobody else's, in an inclusive range.
fn burn_filter(
    cfg: &MachineConfig,
    deployment: &super::metadata::Deployment,
    from: u64,
    to: u64,
) -> Filter {
    Filter::new()
        .address(deployment.token_messenger)
        .event_signature(DepositForBurn::SIGNATURE_HASH)
        .topic2(cfg.module.into_word())
        .from_block(from)
        .to_block(to)
}

/// Adds the burns in `logs` that the ledger doesn't have to `out`, oldest first. An error names the
/// block that could not be read, or none when the log itself didn't say.
async fn take_burns(
    provider: &crate::chain::RootProvider,
    cfg: &MachineConfig,
    store: &Arc<Mutex<IndexerStore>>,
    routes: &[super::metadata::Route],
    mut logs: Vec<alloy::rpc::types::Log>,
    consumed: &mut std::collections::HashSet<String>,
    out: &mut Vec<DiscoveredBurn>,
) -> Result<(), Option<u64>> {
    logs.sort_by_key(|log| (log.block_number, log.log_index));
    for log in &logs {
        let (Some(tx), Some(block), Some(log_index)) =
            (log.transaction_hash, log.block_number, log.log_index)
        else {
            return Err(None);
        };
        let source_tx = format!("{tx:?}");
        let (existing, probes) = {
            let s = store.lock().unwrap();
            let existing = s.operations_by_tx_hash(&source_tx);
            (existing, s.probe_operations())
        };
        let (existing, probes) = (
            existing.map_err(|_| Some(block))?,
            probes.map_err(|_| Some(block))?,
        );
        // A send whose answer was lost is in the ledger by the hash saved before it left. The
        // pass finds it by that hash; here it would become a second record of one transfer.
        if probes
            .iter()
            .any(|op| op.kind == "bridge" && crate::reliability::first_send::signed(op, tx))
        {
            continue;
        }
        let ev = DepositForBurn::decode_log(&log.inner).map_err(|_| Some(block))?;
        // The block timestamp is the anchor; a burn whose block cannot be read is left
        // for a later pass.
        let burn_unix = block_unix(provider, block).await.ok_or(Some(block))?;
        let burn = DiscoveredBurn {
            source_tx,
            block,
            log_index,
            burn_unix: burn_unix as i64,
            amount: ev.amount,
            burn_token: ev.burnToken,
            mint_recipient: Address::from_word(ev.mintRecipient),
            destination_domain: ev.destinationDomain,
            max_fee: ev.maxFee,
            depositor: ev.depositor,
        };
        // A burn on chain whose row was closed as never sent is a contradiction: reopen it.
        reopen_closed_burn_row(store, &existing, chrono::Utc::now().timestamp());
        if !recorded_burn(&existing, &burn, &cfg.chain, routes, consumed) {
            out.push(burn);
        }
    }
    Ok(())
}

async fn block_unix(provider: &crate::chain::RootProvider, block: u64) -> Option<u64> {
    let block = provider.get_block_by_number(block.into()).await.ok()??;
    Some(block.header.timestamp)
}

/// One stored number of the search for older burns, beside the cursor: `next` (the newest block not
/// read yet; 0 once done), `until` (the timestamp to stop at), `stop` (or the block, see
/// [`hand_over`]), `window`, `failures`, `due`, `refused` (how often in a row the connection refused
/// these blocks), `refused_since`, `once` (see [`LOOK_BACK_UNDECIDED`]) and `connection` (which one
/// the look back last asked).
fn older_key(machine: &str, name: &str) -> String {
    format!("{}:older_{name}", cursor_key(machine))
}

/// Installs from before the 7 days searched a fixed number of blocks at the start, on Base about 17
/// hours. The days that left out are searched once, slowly ([`begin_look_back`]).
const LOOK_BACK_UNDECIDED: u64 = 0;
/// Done, or never needed.
const LOOK_BACK_OVER: u64 = 1;
const LOOK_BACK_RUNNING: u64 = 2;
/// The connection doesn't keep these blocks: goes on from here once there is another one.
const LOOK_BACK_REFUSED: u64 = 3;
/// At least this long between two passes of it.
const LOOK_BACK_WAIT_S: u64 = 300;

/// A wallet that is new here: its first search has all 7 days, so it needs no look back.
fn start_first(store: &IndexerStore, machine: &str, first_cursor: u64) -> crate::Result<()> {
    store.set_checkpoint(&older_key(machine, "once"), LOOK_BACK_OVER)?;
    start_older(store, machine, first_cursor)
}

/// The one look back of an install from before the 7 days: from its oldest saved reading, which is up
/// to a day younger than its start (older readings are thinned to one a day), to 7 days before that.
async fn begin_look_back(
    machine: &str,
    store: &Arc<Mutex<IndexerStore>>,
    provider: &crate::chain::RootProvider,
    now: u64,
) -> Option<()> {
    let (oldest, cursor) = {
        let s = store.lock().unwrap();
        if older(&s, machine, "once") != LOOK_BACK_UNDECIDED || bridge_in_flight(&s, machine) {
            return None;
        }
        let Some(oldest) = s.oldest_snapshot_ts(machine).ok()? else {
            return s
                .set_checkpoint(&older_key(machine, "once"), LOOK_BACK_OVER)
                .ok();
        };
        // If the block can't be found now, not again at once.
        s.set_checkpoint(
            &older_key(machine, "due"),
            now.saturating_add(LOOK_BACK_WAIT_S),
        )
        .ok()?;
        let cursor = s.checkpoint(&cursor_key(machine)).ok()??;
        (u64::try_from(oldest).ok()?, cursor)
    };
    let at = block_at(provider, oldest, cursor).await?;
    let until = oldest.saturating_sub(OLDER_SEARCH_SECONDS + 24 * 60 * 60);
    let s = store.lock().unwrap();
    start_older(&s, machine, 0).ok()?;
    s.set_checkpoint(&older_key(machine, "until"), until.max(1))
        .ok()?;
    s.set_checkpoint(&older_key(machine, "once"), LOOK_BACK_RUNNING)
        .ok()?;
    s.set_checkpoint(&older_key(machine, "next"), at).ok()
}

fn is_look_back(store: &IndexerStore, machine: &str) -> bool {
    matches!(
        older(store, machine, "once"),
        LOOK_BACK_RUNNING | LOOK_BACK_REFUSED
    )
}

/// Whether the look back may ask `endpoints` now. Another connection than last time starts with a
/// clean count.
fn look_back_may_go_on(store: &IndexerStore, machine: &str, endpoints: &[String]) -> bool {
    if bridge_in_flight(store, machine) {
        return false;
    }
    // Kept as a number, so no address is stored.
    let hash = alloy::primitives::keccak256(endpoints.join("\n"));
    let mut first = [0; 8];
    first.copy_from_slice(&hash[..8]);
    let connection = u64::from_be_bytes(first) >> 1;
    if connection == older(store, machine, "connection") {
        return older(store, machine, "once") == LOOK_BACK_RUNNING;
    }
    [
        ("refused", 0),
        ("window", 0),
        ("failures", 0),
        ("once", LOOK_BACK_RUNNING),
        ("connection", connection),
    ]
    .into_iter()
    .all(|(name, value)| {
        store
            .set_checkpoint(&older_key(machine, name), value)
            .is_ok()
    })
}

/// The first block after `unix`, at most `newest`: about 25 small reads.
async fn block_at(provider: &crate::chain::RootProvider, unix: u64, newest: u64) -> Option<u64> {
    if block_unix(provider, newest).await? <= unix {
        return Some(newest);
    }
    let (mut before, mut after) = (0, newest);
    while after - before > 1 {
        let mid = before + (after - before) / 2;
        if block_unix(provider, mid).await? <= unix {
            before = mid;
        } else {
            after = mid;
        }
    }
    Some(after)
}

/// Starts the search for older burns below the first cursor. `next` is written last: without it
/// nothing has started.
fn start_older(store: &IndexerStore, machine: &str, first_cursor: u64) -> crate::Result<()> {
    for name in ["until", "stop", "window", "failures", "due", "refused"] {
        store.set_checkpoint(&older_key(machine, name), 0)?;
    }
    store.set_checkpoint(&older_key(machine, "next"), first_cursor.saturating_sub(1))
}

/// Gives the blocks from the saved position `from` up to `head` to the older search. All of them,
/// also past [`OLDER_SEARCH_SECONDS`]: Orbit has promised to read them. An older search that isn't
/// done keeps its own end, which lies below `from`, and starts again from the newest block.
fn hand_over(store: &IndexerStore, machine: &str, from: u64, head: u64) -> crate::Result<()> {
    if older(store, machine, "next") == 0 {
        start_older(store, machine, 0)?;
        store.set_checkpoint(&older_key(machine, "stop"), from)?;
    } else if is_look_back(store, machine) {
        // Part of a search now that must not be given up.
        store.set_checkpoint(&older_key(machine, "once"), LOOK_BACK_OVER)?;
    }
    store.set_checkpoint(&older_key(machine, "due"), 0)?;
    store.set_checkpoint(&older_key(machine, "next"), head.saturating_sub(1))
}

/// Whether the connection answers a range as large as the refused `from..=to` at the newest block:
/// then the age was the reason, not the size.
async fn only_older_is_refused(
    provider: &crate::chain::RootProvider,
    cfg: &MachineConfig,
    deployment: &super::metadata::Deployment,
    from: u64,
    to: u64,
    head: u64,
) -> bool {
    let newest = head.saturating_sub(to - from);
    newest > to
        && super::log_scan::read(provider, &burn_filter(cfg, deployment, newest, head))
            .await
            .is_ok()
}

/// What one pass over the older blocks learned. Saved ([`OlderPass::save`]) only once its burns are
/// durable.
#[derive(Debug, Default)]
pub(crate) struct OlderPass {
    pub burns: Vec<DiscoveredBurn>,
    next: u64,
    window: u64,
    failed: bool,
    /// It failed because the connection refused the blocks, not because it was busy or silent.
    refused: bool,
}

/// Refusals in a row before the user is told. Each one asked for a much smaller range than the one
/// before ([`super::log_scan::Scan::window_after`]), so by the third the size isn't the reason.
const REFUSALS_BEFORE_SAYING: u64 = 3;

/// Since when this machine's connection has refused the older blocks while the search for new burns
/// works. `None` otherwise, and again as soon as an older block was read.
pub(crate) fn older_refused_since(store: &IndexerStore, machine: &str) -> Option<i64> {
    let told = older(store, machine, "next") > 0
        && !is_look_back(store, machine)
        && older(store, machine, "refused") >= REFUSALS_BEFORE_SAYING
        && load_schedule(store, machine).failures == 0;
    told.then(|| i64::try_from(older(store, machine, "refused_since")).unwrap_or(0))
}

/// The state [`older_refused_since`] reads, for the tests of the places that show it.
#[cfg(test)]
pub(crate) fn set_older_refused(store: &IndexerStore, machine: &str, times: u64, since: u64) {
    for (name, value) in [("next", 1), ("refused", times), ("refused_since", since)] {
        store
            .set_checkpoint(&older_key(machine, name), value)
            .unwrap();
    }
}

impl OlderPass {
    pub(crate) fn save(&self, store: &IndexerStore, machine: &str, now: u64, cadence_s: u64) {
        let set = |name, value| {
            let _ = store.set_checkpoint(&older_key(machine, name), value);
        };
        let failures = if self.failed {
            older(store, machine, "failures") + 1
        } else {
            0
        };
        let wait = crate::portfolio::poller::backoff_delay(
            cadence_s,
            u32::try_from(failures).unwrap_or(u32::MAX),
        );
        // A busy or silent connection says nothing about the blocks: the count stays.
        if self.refused {
            let refused = older(store, machine, "refused");
            if refused == 0 {
                set("refused_since", now);
            }
            set("refused", refused + 1);
        } else if !self.failed {
            set("refused", 0);
        }
        let look_back = is_look_back(store, machine);
        if look_back && self.next == 0 {
            set("once", LOOK_BACK_OVER);
        } else if look_back && older(store, machine, "refused") >= REFUSALS_BEFORE_SAYING {
            set("once", LOOK_BACK_REFUSED);
        }
        set("next", self.next);
        set("window", self.window);
        set("failures", failures);
        set(
            "due",
            if self.failed {
                now.saturating_add(wait)
            } else if look_back {
                now.saturating_add(LOOK_BACK_WAIT_S)
            } else {
                0
            },
        );
    }
}

fn older(store: &IndexerStore, machine: &str, name: &str) -> u64 {
    let value = store.checkpoint(&older_key(machine, name));
    value.ok().flatten().unwrap_or(0)
}

/// One bounded pass over the blocks before the first cursor, from the newest down to
/// [`OLDER_SEARCH_SECONDS`] before it, or to where [`hand_over`] says. `None` when there is nothing to do now. It has its own size
/// and its own waits: a connection that keeps no old logs never holds back the search for new burns.
pub(crate) async fn older_pass(
    machine: &str,
    cfg: &MachineConfig,
    store: &Arc<Mutex<IndexerStore>>,
    providers: &Providers,
    settings: &Settings,
    deployment: &super::metadata::Deployment,
    now: u64,
) -> Option<OlderPass> {
    let (next, saved_until, stop) = {
        let s = store.lock().unwrap();
        if now < older(&s, machine, "due") {
            return None;
        }
        let get = |name| older(&s, machine, name);
        (get("next"), get("until"), get("stop"))
    };
    let provider = providers.get(&cfg.chain).ok()?;
    if next == 0 {
        // Starts with the next pass.
        let _ = begin_look_back(machine, store, provider, now).await;
        return None;
    }
    {
        let s = store.lock().unwrap();
        let endpoints = providers.endpoints(&cfg.chain).unwrap_or(&[]);
        if is_look_back(&s, machine) && !look_back_may_go_on(&s, machine, endpoints) {
            return None;
        }
    }
    let until = if saved_until > 0 || stop > 0 {
        saved_until
    } else {
        let until = block_unix(provider, next)
            .await?
            .saturating_sub(OLDER_SEARCH_SECONDS)
            .max(1);
        let _ = store
            .lock()
            .unwrap()
            .set_checkpoint(&older_key(machine, "until"), until);
        until
    };
    let installed = crate::packages::registry::PackageRegistry::new(settings.registry_dir())
        .list(machine)
        .unwrap_or_default();
    let scope =
        super::selection::BridgeScope::read(provider, &cfg.chain, cfg.module, &installed).await;
    let routes = super::metadata::tracking_routes(settings, machine, &scope).ok()?;
    let window = older(&store.lock().unwrap(), machine, "window");
    // Refusals here can be about age, so they are remembered apart from the other searches'.
    let mut connection = providers.endpoints(&cfg.chain).unwrap_or(&[]).to_vec();
    connection.push("older".into());
    let chunk = settings.mcp.event_chunk_size.max(1);
    let mut scan =
        super::log_scan::Scan::new((window > 0).then_some(window), chunk).on(Some(&connection));
    let mut pass = OlderPass::default();
    let mut consumed = std::collections::HashSet::new();
    // Counted downwards: `read` blocks below and including `next` are done.
    let mut read = 0;
    pass.window = loop {
        let Some(to) = scan.end(read, next.saturating_sub(stop)) else {
            break scan.window();
        };
        let filter = burn_filter(cfg, deployment, next - to, next - read);
        match super::log_scan::read(provider, &filter).await {
            Ok(logs) => {
                scan.answered();
                let out = &mut pass.burns;
                if take_burns(provider, cfg, store, &routes, logs, &mut consumed, out)
                    .await
                    .is_err()
                {
                    break scan.window();
                }
                read = to + 1;
            }
            Err(e) if scan.retry_smaller(&e) => {}
            Err(e) => {
                tracing::warn!(machine, from = next - to, to = next - read, error = %crate::redact::url(&e), "cctp discovery: older blocks could not be read; trying again later");
                pass.refused =
                    read == 0 && !crate::indexer::event_sync::is_transient_connection_error(&e);
                break scan.window_after(&e);
            }
        }
    };
    pass.failed = read == 0;
    pass.next = next.saturating_sub(read);
    let lowest = (pass.next + 1).min(next);
    let at_the_end = if stop > 0 {
        lowest <= stop
    } else {
        block_unix(provider, lowest)
            .await
            .is_some_and(|t| t <= until)
    };
    if !pass.failed && at_the_end {
        tracing::info!(machine, lowest, "cctp discovery: the older blocks are read");
        pass.next = 0;
    }
    Some(pass)
}

/// Reopens the ledger row (keyed on the burn's own tx hash) that was closed as never sent
/// for a burn found on chain. The closed row still counts as recorded, so no second row is made.
pub(crate) fn reopen_closed_burn_row(
    store: &Arc<Mutex<IndexerStore>>,
    existing: &[OperationRow],
    now: i64,
) {
    if let Some(closed) = existing.iter().find(|o| {
        o.kind == "bridge"
            && matches!(
                o.status.as_str(),
                crate::reliability::status::NOT_ON_CHAIN
                    | crate::reliability::status::NOT_EXECUTED_ATTESTED
            )
    }) {
        crate::bridges::absence::reopen(store, closed, now, Some("the burn scan found it"));
    }
}

pub fn advance_cursor(store: &Arc<Mutex<IndexerStore>>, machine: &str, block: u64) {
    if let Err(e) = store
        .lock()
        .unwrap()
        .set_checkpoint(&cursor_key(machine), block)
    {
        tracing::warn!(machine, block, error = %e, "cctp discovery: could not persist the scan cursor; the window will be re-scanned, which is the safe direction");
    }
}

/// When the next discovery pass is due for one machine, and how many passes in a row read
/// nothing. Stored beside the cursor and tagged with this process's run, so a new process
/// always scans at boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Schedule {
    pub run: u64,
    pub next_due: u64,
    pub failures: u64,
}

/// This process's run tag: never 0, so an empty schedule is never "ours".
pub(crate) fn run_id() -> u64 {
    static RUN: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *RUN.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let seed = format!("{}:{nanos}", std::process::id());
        let word = alloy::primitives::keccak256(seed.as_bytes());
        // Within i64: the checkpoints table stores a signed integer.
        (u64::from_be_bytes(word[..8].try_into().unwrap_or_default()) & i64::MAX as u64).max(1)
    })
}

/// Every checkpoint this scan keeps for one wallet.
pub(crate) fn scan_keys(machine: &str) -> Vec<String> {
    let base = cursor_key(machine);
    [base.clone(), format!("{base}:window")]
        .into_iter()
        .chain(schedule_keys(machine))
        .collect()
}

fn schedule_keys(machine: &str) -> [String; 3] {
    let base = cursor_key(machine);
    [
        format!("{base}:run"),
        format!("{base}:next_due"),
        format!("{base}:failures"),
    ]
}

pub(crate) fn load_schedule(store: &IndexerStore, machine: &str) -> Schedule {
    let [run, next_due, failures] =
        schedule_keys(machine).map(|k| store.checkpoint(&k).ok().flatten().unwrap_or(0));
    Schedule {
        run,
        next_due,
        failures,
    }
}

pub(crate) fn save_schedule(store: &IndexerStore, machine: &str, s: Schedule) {
    let [run, next_due, failures] = schedule_keys(machine);
    // Best effort: a lost schedule only means an earlier pass.
    let _ = store.set_checkpoint(&run, s.run);
    let _ = store.set_checkpoint(&next_due, s.next_due);
    let _ = store.set_checkpoint(&failures, s.failures);
}

/// Whether a discovery pass is due now.
///
/// - A schedule from another process run: due (boot always scans).
/// - After a pass that read nothing: due only once the backoff has passed,
///   in flight or not, so a failing window is not asked again every pass.
/// - A bridge in flight: due on every pass of the caller (its own pace,
///   unchanged).
/// - Otherwise: due at the background cadence (the RPC usage mode).
pub(crate) fn due(s: &Schedule, run: u64, now: u64, in_flight: bool) -> bool {
    if s.run != run {
        return true;
    }
    if s.failures > 0 {
        return now >= s.next_due;
    }
    in_flight || now >= s.next_due
}

/// The schedule after a pass. `cadence_s` is the background cadence; a
/// failed pass waits `portfolio::poller::backoff_delay(cadence_s, failures)`,
/// the same doubling and cap the snapshot poll uses.
pub(crate) fn after_pass(
    prev: Schedule,
    run: u64,
    now: u64,
    pass: &ScanPass,
    cadence_s: u64,
) -> Schedule {
    if pass.failed() {
        let failures = if prev.run == run {
            prev.failures + 1
        } else {
            1
        };
        let wait = crate::portfolio::poller::backoff_delay(
            cadence_s,
            u32::try_from(failures).unwrap_or(u32::MAX),
        );
        return Schedule {
            run,
            next_due: now.saturating_add(wait),
            failures,
        };
    }
    Schedule {
        run,
        // Still catching up (the pass budget ran out): the next pass goes on.
        next_due: if pass.complete {
            now.saturating_add(cadence_s)
        } else {
            now
        },
        failures: 0,
    }
}

/// Whether this machine's wallet has a transfer on its way (`own_transfer`). An
/// unreadable ledger counts as in flight: the caller's own pace, as before.
pub(crate) fn bridge_in_flight(store: &IndexerStore, machine: &str) -> bool {
    store.pending_operations().map_or(true, |rows| {
        rows.iter()
            .any(|op| store.own_transfer(op, machine).unwrap_or(true))
    })
}

/// The background cadence in force: an explicit `[mcp] poll_interval_s`,
/// else the RPC usage mode's.
pub(crate) fn cadence_s(store: &IndexerStore, settings: &Settings) -> u64 {
    crate::rpc_usage::background_interval_s(
        settings.mcp.poll_interval_set,
        settings.mcp.poll_interval_s,
        crate::rpc_usage::effective_mode(store, settings.mcp.rpc_usage_mode),
    )
    .max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indexer::store::OperationRow;

    /// The pass checks a deployment's fixed facts once per endpoint set and deployment;
    /// any change is checked again.
    #[test]
    fn fixed_facts_are_checked_once_per_endpoint_set() {
        let d = crate::bridges::metadata::Deployment {
            domain: 6,
            usdc: Address::repeat_byte(0x71),
            token_messenger: Address::repeat_byte(0x72),
            message_transmitter: Address::repeat_byte(0x73),
            registry: Address::repeat_byte(0x74),
            encoder: Address::repeat_byte(0x75),
            bridge_id: 3,
            capabilities: crate::bridges::metadata::Capabilities {
                standard: true,
                fast: true,
            },
        };
        let urls = vec!["http://sf-e2e-f7.invalid/a".to_string()];
        let key = verified_key(8453, &urls, &d);
        assert!(!endpoint_verified(&key));
        remember_verified(key.clone());
        assert!(endpoint_verified(&key));
        let other = vec!["http://sf-e2e-f7.invalid/b".to_string()];
        assert!(!endpoint_verified(&verified_key(8453, &other, &d)));
        let mut moved = d.clone();
        moved.message_transmitter = Address::repeat_byte(0x76);
        assert!(!endpoint_verified(&verified_key(8453, &urls, &moved)));
        assert!(!endpoint_verified(&verified_key(1, &urls, &d)));
    }

    const BURN_TX: &str = "0xf4f2972c000000000000000000000000000000000000000000000000000031d9";
    const SAFE: &str = "0xe599729C2EF323B5758211ee4908CF384Eb18E44";

    fn pipeline_row(tx: &str, status: &str) -> OperationRow {
        OperationRow {
            id: "agent-idempotency-key-42".into(), // NOT derived from the tx
            machine: "base_safe".into(),
            kind: "bridge".into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some(tx.into()),
            detail_json: "{}".into(),
            created_unix: 1_800_000_000,
            updated_unix: 1_800_000_000,
        }
    }

    fn burn() -> DiscoveredBurn {
        DiscoveredBurn {
            source_tx: BURN_TX.into(),
            block: 49_450_971,
            log_index: 7,
            burn_unix: 1_800_000_000,
            amount: U256::from(15_000_000u64),
            burn_token: "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"
                .parse()
                .unwrap(),
            mint_recipient: SAFE.parse().unwrap(),
            destination_domain: 0,
            max_fee: U256::ZERO,
            depositor: SAFE.parse().unwrap(),
        }
    }

    /// One burn, one row, even when the two creation paths use different row ids: the only
    /// shared value is the broadcast hash.
    #[test]
    fn a_burn_recorded_by_the_pipeline_is_never_discovered_again() {
        let b = burn();
        // The pipeline's row shares NO id with what discovery would create.
        let existing = vec![pipeline_row(BURN_TX, "pending")];
        assert_ne!(
            existing[0].id,
            b.op_id(),
            "ids differ — that is the premise"
        );
        assert!(
            already_recorded(&existing, &b.source_tx),
            "correlation must be on the broadcast hash, which is the only shared value"
        );

        // …at any status: a settled burn is not pending, and rediscovering it would create a second row.
        for status in ["pending", "executed", "send_unconfirmed", "refunded"] {
            assert!(
                already_recorded(&[pipeline_row(BURN_TX, status)], &b.source_tx),
                "a burn at status {status} is still the same burn"
            );
        }

        // Hash case must not defeat it: the pipeline records `format!("{:?}")` and a
        // scan could produce either case.
        assert!(already_recorded(
            &[pipeline_row(&BURN_TX.to_uppercase(), "pending")],
            &b.source_tx
        ));

        // A DIFFERENT burn is not suppressed — the dedupe must not be a blanket.
        let other = "0xdeadbeef00000000000000000000000000000000000000000000000000000001";
        assert!(!already_recorded(
            &[pipeline_row(other, "pending")],
            &b.source_tx
        ));
    }

    /// The burn scan reopens the closed row keyed on the burn's own hash; no second row is created.
    #[test]
    fn a_burn_found_for_a_row_closed_as_never_sent_reopens_that_row_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(
            IndexerStore::open(&dir.path().join("t.db")).unwrap(),
        ));
        let mut closed = pipeline_row(BURN_TX, crate::reliability::status::NOT_ON_CHAIN);
        closed.kind = "bridge".into();
        let mut other = closed.clone();
        other.id = "other".into();
        other.tx_hash =
            Some("0xdeadbeef00000000000000000000000000000000000000000000000000000001".into());
        for row in [&closed, &other] {
            store.lock().unwrap().record_operation(row).unwrap();
        }
        let existing = store
            .lock()
            .unwrap()
            .operations_by_tx_hash(BURN_TX)
            .unwrap();
        assert!(
            already_recorded(&existing, &burn().source_tx),
            "the closed row is still this burn's row: nothing new is created"
        );
        reopen_closed_burn_row(&store, &existing, 1_900_000_000);
        let g = store.lock().unwrap();
        let reopened = g.get_operation(&closed.id).unwrap().unwrap();
        assert_eq!(reopened.status, crate::reliability::status::PENDING);
        assert!(reopened.reason.unwrap().contains("burn scan"));
        assert_eq!(
            g.get_operation("other").unwrap().unwrap().status,
            crate::reliability::status::NOT_ON_CHAIN,
            "a different transfer is untouched"
        );
    }

    #[test]
    fn multi_burn_logs_have_distinct_ids_and_one_legacy_row_covers_only_one_burn() {
        let first = burn();
        let mut second = burn();
        second.log_index += 1;
        assert_ne!(first.op_id(), second.op_id());
        let existing = vec![pipeline_row(BURN_TX, "pending")];
        let mut consumed = std::collections::HashSet::new();
        assert!(recorded_burn(&existing, &first, "base", &[], &mut consumed));
        assert!(!recorded_burn(
            &existing,
            &second,
            "base",
            &[],
            &mut consumed
        ));
        let mut discovered = pipeline_row(BURN_TX, "pending");
        discovered.id = first.op_id();
        assert!(recorded_burn(
            &[discovered.clone()],
            &first,
            "base",
            &[],
            &mut consumed
        ));
        assert!(!recorded_burn(
            &[discovered],
            &second,
            "base",
            &[],
            &mut consumed
        ));
    }

    /// A dedupe failure would sum the same burn twice in `in_flight_raw_by_token`.
    #[test]
    fn one_row_means_in_flight_is_not_double_counted() {
        let b = burn();
        let row = b.to_pending("base", "mainnet");
        let token: Address = row.input_token.parse().unwrap();

        let single = crate::bridges::in_flight_raw_by_token(std::slice::from_ref(&row)).0;
        assert_eq!(single.get(&token).copied(), Some(U256::from(15_000_000u64)));

        // What a dedupe failure would have produced.
        let doubled = crate::bridges::in_flight_raw_by_token(&[row.clone(), row]).0;
        assert_eq!(
            doubled.get(&token).copied(),
            Some(U256::from(30_000_000u64)),
            "two rows really do double the credit — which is why the dedupe is a merge blocker"
        );
    }

    /// The escalation clock is anchored to the burn block, not to discovery time.
    #[test]
    fn the_row_is_anchored_to_the_burn_block_not_to_discovery_time() {
        let mut b = burn();
        let three_days = 3 * 24 * 60 * 60;
        b.burn_unix = 1_800_000_000 - three_days;
        let row = b.to_pending("base", "mainnet");
        assert_eq!(row.sent_unix, b.burn_unix);
        assert_eq!(row.sent_block, Some(49_450_971));

        // Discovered now, it is already past the escalation threshold: the age comes from the chain.
        let esc = crate::bridges::cctp_claim::escalation(
            &row,
            &crate::bridges::iris::Attestation::Pending,
            1_800_000_000,
        );
        assert!(
            esc.is_some(),
            "a three-day-old burn must be loud the FIRST time it is discovered"
        );
        assert!(esc.unwrap().message().contains("4320 minutes"));
    }

    /// The search's note is the only difference to the record of a send of Orbit's own.
    #[test]
    fn only_a_row_the_search_writes_has_the_note() {
        let mut own = serde_json::to_value(burn().record("base", "mainnet", None)).unwrap();
        let mut found = serde_json::to_value(burn().to_pending("base", "mainnet")).unwrap();
        assert!(own["settled_by"].is_null());
        assert_eq!(
            found["settled_by"],
            serde_json::json!(crate::bridges::FOUND_LATER_UNCHECKED)
        );
        found["settled_by"] = serde_json::Value::Null;
        own["settled_by"] = serde_json::Value::Null;
        assert_eq!(found, own);
    }

    /// The row carries the recipient from the EVENT, so settlement matching gets a
    /// fact and never falls back to the one-mint heuristic.
    #[test]
    fn the_discovered_row_carries_the_recipient_from_the_event() {
        let row = burn().to_pending("base", "mainnet");
        assert_eq!(
            row.recipient.to_lowercase(),
            SAFE.to_lowercase(),
            "mintRecipient is in the burn event — there is no reason to guess it later"
        );
        // maxFee 0 ⇒ the amounts are equal ⇒ the tracking block says self-claim.
        assert_eq!(row.input_amount, row.min_output_amount);
        assert!(
            crate::bridges::tracking::tracking_block(&row, Some(6)).contains("self-claim"),
            "a maxFee-0 burn is a self-claim, derived rather than assumed"
        );
    }
}

#[cfg(test)]
mod schedule_tests {
    use super::*;

    /// Handing over the blocks from a saved position: a finished older search ends there, one that is
    /// still going keeps its own, earlier end.
    #[test]
    fn a_hand_over_never_shortens_a_search_that_is_still_going() {
        let dir = tempfile::tempdir().unwrap();
        let store = IndexerStore::open(&dir.path().join("t.db")).unwrap();
        let state = || ["next", "stop", "until"].map(|n| older(&store, "m", n));
        hand_over(&store, "m", 500, 900).unwrap();
        assert_eq!(state(), [899, 500, 0]);
        // Refused again before the position was saved.
        hand_over(&store, "m", 500, 950).unwrap();
        assert_eq!(state(), [949, 500, 0]);
        // A first search on its way down to a timestamp.
        start_older(&store, "m", 400).unwrap();
        store.set_checkpoint(&older_key("m", "until"), 77).unwrap();
        hand_over(&store, "m", 500, 1_000).unwrap();
        assert_eq!(state(), [999, 0, 77]);
    }

    /// Only refusals count. A busy or silent connection neither adds one nor takes one away, and
    /// nothing is said while the search for new burns fails too.
    #[test]
    fn only_refusals_in_a_row_are_said() {
        let dir = tempfile::tempdir().unwrap();
        let store = IndexerStore::open(&dir.path().join("t.db")).unwrap();
        let save = |failed: bool, refused: bool, now: u64| {
            let pass = OlderPass {
                next: 100,
                window: 1,
                failed,
                refused,
                ..Default::default()
            };
            pass.save(&store, "m", now, 60);
        };
        let said = || older_refused_since(&store, "m");
        for now in 1..=10 {
            save(true, false, now);
        }
        assert_eq!(said(), None, "busy or silent only");
        save(true, true, 20);
        save(true, true, 21);
        save(true, false, 22);
        assert_eq!(said(), None, "two refusals");
        save(true, true, 23);
        assert_eq!(said(), Some(20));
        let schedule = |failures| Schedule {
            run: 1,
            next_due: 0,
            failures,
        };
        save_schedule(&store, "m", schedule(1));
        assert_eq!(said(), None, "new burns aren't found either");
        save_schedule(&store, "m", schedule(0));
        assert_eq!(said(), Some(20));
        save(false, false, 24);
        assert_eq!(said(), None, "an older block was read");
    }

    fn pass(complete: bool, progressed: bool) -> ScanPass {
        ScanPass {
            complete,
            progressed,
            ..Default::default()
        }
    }

    /// A schedule written by another process never delays the boot pass.
    #[test]
    fn another_runs_schedule_is_always_due() {
        let s = Schedule {
            run: 7,
            next_due: u64::MAX,
            failures: 3,
        };
        assert!(due(&s, 8, 0, false));
        assert!(!due(&s, 7, 0, false));
    }

    #[test]
    fn idle_waits_for_the_cadence_in_flight_does_not() {
        let s = after_pass(Schedule::default(), 1, 1_000, &pass(true, true), 300);
        assert_eq!(s.next_due, 1_300);
        assert!(!due(&s, 1, 1_030, false));
        assert!(due(&s, 1, 1_030, true));
        assert!(due(&s, 1, 1_300, false));
    }

    #[test]
    fn a_pass_that_read_nothing_backs_off_even_in_flight() {
        let first = after_pass(Schedule::default(), 1, 1_000, &pass(false, false), 60);
        assert_eq!((first.failures, first.next_due), (1, 1_120));
        assert!(!due(&first, 1, 1_030, true));
        let second = after_pass(first, 1, 1_120, &pass(false, false), 60);
        assert_eq!((second.failures, second.next_due), (2, 1_360));
        // Capped like the snapshot poll's backoff.
        let mut s = second;
        for _ in 0..20 {
            s = after_pass(s, 1, 0, &pass(false, false), 60);
        }
        assert_eq!(s.next_due, 900);
        // Any progress clears it.
        let ok = after_pass(s, 1, 2_000, &pass(true, true), 60);
        assert_eq!((ok.failures, ok.next_due), (0, 2_060));
    }

    #[test]
    fn a_pass_cut_short_by_its_budget_goes_on_next_pass() {
        let s = after_pass(Schedule::default(), 1, 1_000, &pass(false, true), 300);
        assert_eq!(s.failures, 0);
        assert!(due(&s, 1, 1_000, false));
    }
}
