//! Background snapshot poller. Three tokio tasks share the same handles:
//! snapshots + event-sync, veto-window + expiry, and bridge/CCTP + pending-op
//! reconcile. Each machine poll is bounded so a hung RPC on one machine cannot
//! stall the other loops. Failures stay in `PollStatusMap` and surface on `get_portfolio`.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::Utc;
use futures::FutureExt;
use serde::Serialize;

use crate::{
    chain::Providers, indexer::IndexerStore, instructions::InstructionLibrary,
    portfolio::refresh_snapshot_with_event_chunk, settings::Settings,
};

#[derive(Debug, Clone, Default, Serialize)]
pub struct PollStatus {
    pub consecutive_failures: u32,
    pub last_error: Option<String>,
    pub last_success_unix: Option<i64>,
    pub next_poll_unix: i64,
    /// The last failure was the network connection itself (an RPC error or an
    /// unanswered poll), not, say, a valuation.
    #[serde(default)]
    pub rpc_unreachable: bool,
    /// The Safe, and its network, whose own list of modules this process read at the last poll and
    /// found without Orbit's module ([`has_no_module`]). Names the Safe, since a name can pass to
    /// another wallet.
    #[serde(skip)]
    pub no_module: Option<(String, alloy::primitives::Address)>,
    /// What a wallet that isn't set up holds, looked at now and then ([`super::left_out`]).
    #[serde(skip)]
    pub left_out_look: Option<super::left_out::Look>,
}

/// Whether `safe`'s list of enabled modules answered in full and holds nothing that could be
/// Orbit's module. A read without an answer, a list that may go on, and a module that answers only
/// some of the questions all say no.
async fn has_no_module(
    provider: &alloy::providers::DynProvider,
    safe: alloy::primitives::Address,
) -> bool {
    use crate::onboard::discover;
    let read = async {
        let modules = discover::enabled_modules(provider, safe).await.ok()?;
        if modules.len() >= discover::MODULE_PAGE {
            return None;
        }
        for m in modules {
            let c = discover::probe(provider, m).await;
            if c.unread || !c.matched.is_empty() {
                return None;
            }
        }
        Some(())
    };
    matches!(
        tokio::time::timeout(Duration::from_secs(15), read).await,
        Ok(Some(()))
    )
}

/// Whether a reading failed because the connection was busy or never answered. A wallet without a
/// module fails with "no code at …", which is an answer.
fn failed_on_the_connection(why: &str) -> bool {
    crate::indexer::event_sync::is_transient_connection_error(why)
}

/// [`PollStatus::no_module`] after a poll of `cfg`. The Safe isn't asked when this poll's reading
/// already failed on the connection: that would hold up the other wallets for no answer.
async fn read_no_module(
    provider: &alloy::providers::DynProvider,
    cfg: &crate::settings::MachineConfig,
    connection_failed: bool,
) -> Option<(String, alloy::primitives::Address)> {
    let ask = cfg.module.is_zero() && !cfg.safe.is_zero() && !connection_failed;
    (ask && has_no_module(provider, cfg.safe).await).then(|| (cfg.chain.clone(), cfg.safe))
}

/// Whether the configured Safe is connected and not set up with Orbit: no module in the settings,
/// none on the Safe itself at the last poll, and no setup recorded here. Without that reading it
/// isn't said: a wallet set up on another computer also has no records here.
pub(crate) fn not_set_up(
    settings: &Settings,
    status: Option<&PollStatus>,
    cfg: &crate::settings::MachineConfig,
) -> bool {
    cfg.module.is_zero()
        && !cfg.safe.is_zero()
        && status
            .and_then(|s| s.no_module.as_ref())
            .is_some_and(|(chain, safe)| *chain == cfg.chain && *safe == cfg.safe)
        && !crate::onboard::setup_scope::counts_as_set_up(settings, cfg)
}

pub type PollStatusMap = Arc<Mutex<BTreeMap<String, PollStatus>>>;

type LiveRead<T> = Arc<dyn Fn() -> Option<T> + Send + Sync>;

/// The agent's signer as the poller sees it: read live on every poll, never
/// captured once at start, so a keystore created or unlocked later is used.
#[derive(Clone)]
pub struct LiveSigner {
    operator: LiveRead<alloy::primitives::Address>,
    #[cfg(feature = "write")]
    wallet: LiveRead<alloy::network::EthereumWallet>,
}

impl LiveSigner {
    /// No signer, ever (read-only builds and tests).
    pub fn none() -> Self {
        Self {
            operator: Arc::new(|| None),
            #[cfg(feature = "write")]
            wallet: Arc::new(|| None),
        }
    }

    pub fn new(
        operator: impl Fn() -> Option<alloy::primitives::Address> + Send + Sync + 'static,
        #[cfg(feature = "write")] wallet: impl Fn() -> Option<alloy::network::EthereumWallet>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            operator: Arc::new(operator),
            #[cfg(feature = "write")]
            wallet: Arc::new(wallet),
        }
    }

    /// The signer-derived operator address right now.
    pub fn operator(&self) -> Option<alloy::primitives::Address> {
        (self.operator)()
    }

    /// The operator wallet right now, for the CCTP claim leg only.
    #[cfg(feature = "write")]
    pub fn cctp_claim_wallet(&self) -> Option<alloy::network::EthereumWallet> {
        (self.wallet)()
    }

    /// The `from` for this machine's operator-gated reads on this poll: a
    /// configured `operator_address` first, else the signer as it is now.
    pub fn read_operator(
        &self,
        cfg: &crate::settings::MachineConfig,
    ) -> Option<alloy::primitives::Address> {
        cfg.read_operator(self.operator())
    }
}

/// Whether a chain's network connection answered at the last health read (the
/// poller's last poll of each Safe on it): `Some(false)` while a Safe on the chain
/// fails on the connection itself, `Some(true)` once one has succeeded, `None`
/// before any read. The owner page never says "Connected" on `Some(false)`. A wallet without a module
/// that isn't set up says nothing about the connection: its reading fails on a working one.
pub fn chain_reachability(
    settings: &Settings,
    statuses: &BTreeMap<String, PollStatus>,
    chain: &str,
) -> Option<bool> {
    let on_chain: Vec<&PollStatus> = settings
        .machines
        .iter()
        .filter(|(_, m)| m.chain == chain)
        .filter_map(|(name, m)| Some((statuses.get(name)?, m)))
        .filter(|(_, m)| {
            !m.module.is_zero() || crate::onboard::setup_scope::counts_as_set_up(settings, m)
        })
        .map(|(status, _)| status)
        .collect();
    if on_chain
        .iter()
        .any(|s| s.consecutive_failures > 0 && s.rpc_unreachable)
    {
        Some(false)
    } else if on_chain.iter().any(|s| s.last_success_unix.is_some()) {
        Some(true)
    } else {
        None
    }
}

/// base * 2^failures, capped at 15 minutes.
pub fn backoff_delay(base_s: u64, consecutive_failures: u32) -> u64 {
    let shift = consecutive_failures.min(10);
    base_s.saturating_mul(1u64 << shift).min(900)
}

/// The "poll failed; backing off" log line. The provider error's `Display` can
/// carry an RPC URL with its key, so it goes through `redact::url`.
fn poll_failure_log_error(e: &impl std::fmt::Display) -> String {
    crate::redact::url(&e.to_string())
}

/// How often the poller re-reconciles NON-bridge pending operations. Must be
/// comfortably under `reliability::NONCE_UNCONSUMED_CONFIRM_S` (asserted in the tests below).
const RECONCILE_INTERVAL_S: i64 = 30;

/// Bound on one machine's snapshot + event-sync + budget receipt reads.
/// Chain RPC is 30s; this must outlast one request and still fail closed so
/// a hung machine cannot stall CCTP claims, veto execution, or the heartbeat.
pub(crate) const MACHINE_POLL_TIMEOUT_S: u64 = 45;

const CYCLE_SLEEP: Duration = Duration::from_secs(5);

/// A review queued for a practice copy cannot run outside developer mode
/// (`run_confirmed` refuses it); the veto loop skips it and says so once per review.
#[cfg(feature = "write")]
fn veto_runnable(
    item: &crate::indexer::PendingConfirmation,
    dev_mode: bool,
    warned: &mut std::collections::BTreeSet<String>,
) -> bool {
    if item.target == "mainnet" || dev_mode {
        return true;
    }
    if warned.insert(item.id.clone()) {
        tracing::warn!(pending_id = %item.id, machine = %item.machine, "a review for a practice copy is due but practice runs need developer mode; left as it is");
    }
    false
}

/// Which of the two background jobs of a Safe are due. The spot check is due on
/// the base poll interval whatever the usage mode; only the refresh follows the mode's cadence.
pub(crate) fn gates(
    now: i64,
    last_spot: Option<i64>,
    last_refresh: Option<i64>,
    base_interval: u64,
    cadence: u64,
) -> (bool, bool) {
    let due = |last: Option<i64>, every: u64| {
        last.is_none_or(|t| now.saturating_sub(t) >= i64::try_from(every).unwrap_or(i64::MAX))
    };
    (due(last_spot, base_interval), due(last_refresh, cadence))
}

/// How often the poller still takes a reading of a Safe nobody asked about.
///
/// The finest history `get_history` serves is one point an hour and the owner
/// page's "since yesterday" needs a point from about a day ago, so one reading an
/// hour keeps both; everything else is read on demand.
pub(crate) const HISTORY_SAMPLE_S: u64 = 3_600;

/// The least time between two readings taken early for a transfer.
const TRANSFER_REREAD_MIN_S: i64 = 15;

/// The readings of one Safe taken early in a row for a transfer the saved one can't count.
/// Each doubles the wait before the next: an endpoint stuck at an old block gives readings
/// that can't count the transfer either.
#[derive(Default)]
struct EarlyReads(u32);

impl EarlyReads {
    /// Whether to read now for a transfer: not right after the last reading, and never while
    /// readings fail (those keep their backoff). `misses` looks at the saved reading; once that
    /// counts every transfer, whoever took it, the waits start over.
    fn due(
        &mut self,
        now: i64,
        last_refresh: Option<i64>,
        failures: u32,
        misses: impl FnOnce() -> bool,
    ) -> bool {
        let wait = TRANSFER_REREAD_MIN_S << self.0.min(16);
        let allowed = failures == 0 && last_refresh.is_none_or(|t| now - t >= wait);
        if !allowed && self.0 == 0 {
            return false;
        }
        if !misses() {
            self.0 = 0;
            return false;
        }
        if allowed {
            self.0 += 1;
        }
        allowed
    }
}

/// Whether the poller takes a reading of a Safe nobody asked about. A Safe
/// whose saved reading another Safe's limit is evaluated against
/// (`feeds_a_limit`, see [`limit_feeding_safes`]) keeps the usage mode's
/// cadence, unchanged (`by_cadence`, from [`gates`]). Every other Safe is read
/// on demand, plus one history sample in each clock hour: due once the last
/// reading is from an earlier hour (aligned to `get_history`'s hourly
/// buckets, so none is skipped), and never more often than the cadence.
pub(crate) fn background_reading_due(
    now: i64,
    last: Option<i64>,
    by_cadence: bool,
    feeds_a_limit: bool,
) -> bool {
    if feeds_a_limit {
        return by_cadence;
    }
    let hour = |t: i64| t.div_euclid(HISTORY_SAMPLE_S as i64);
    by_cadence && last.is_none_or(|t| hour(t) < hour(now))
}

/// The Safes whose saved readings a fleet-wide (global) limit counts for
/// ANOTHER Safe's action. `pipeline::evaluate_global` reads every governed
/// Safe's saved reading (`governed_docs`, "served from cache"); only the
/// acting Safe is read again inline (`ensure_nav_fresh`). A sibling reading
/// older than three base intervals is left out of the total
/// (`g1_runtime::gather_denominator`), which tightens the limit. So when a
/// global mandate governs two or more configured Safes, all of them keep
/// their background cadence. One Safe alone is always read inline.
#[cfg_attr(not(feature = "write"), allow(dead_code))]
pub(crate) fn limit_feeding_safes(
    governed: &[String],
    configured: impl Fn(&str) -> bool,
) -> std::collections::BTreeSet<String> {
    let here: std::collections::BTreeSet<String> =
        governed.iter().filter(|s| configured(s)).cloned().collect();
    if here.len() >= 2 {
        here
    } else {
        Default::default()
    }
}

/// When the poller last read a Safe, for its background schedule. A saved reading
/// newer than the poller's own (one someone asked for) counts, so it is not
/// repeated in the background. Before the poller's first reading in this process
/// there is none, so each Safe is read once at start.
pub(crate) fn last_read(poller: Option<i64>, saved: Option<i64>) -> Option<i64> {
    poller.map(|p| saved.map_or(p, |s| p.max(s)))
}

/// A reading taken on demand reports its outcome where the background poll's
/// would (`PollStatus`), so the connection status and the saved-balances warning
/// follow the last reading. `failed`: `None` it succeeded; `Some(rpc)` it failed,
/// `rpc` when on the connection itself. Never moves the poller's own schedule.
pub(crate) fn note_reading(
    statuses: &PollStatusMap,
    machine: &str,
    now: i64,
    failed: Option<bool>,
) {
    let mut st = statuses.lock().unwrap_or_else(|p| p.into_inner());
    let entry = st.entry(machine.to_string()).or_default();
    match failed {
        None => {
            entry.consecutive_failures = 0;
            entry.rpc_unreachable = false;
            entry.last_error = None;
            entry.last_success_unix = Some(now);
        }
        Some(rpc) => {
            entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
            entry.rpc_unreachable = rpc;
            entry.last_error = Some("an on-demand reading failed".into());
        }
    }
}

/// Boot sweep of reviews stranded `executing`. A review claimed before this process's poller was
/// spawned was claimed by one that ended: single_instance leaves no other actor, and
/// `claim_pending` refuses non-`pending` rows. The owner page is up while the sweep's turn comes, so
/// a review claimed since then is being sent and stays claimed.
fn sweep_stranded_at_start(
    store: &IndexerStore,
    started_unix: i64,
    now: i64,
) -> crate::Result<Vec<crate::indexer::store::PendingConfirmation>> {
    store.sweep_stranded_executing(started_unix - 1, now)
}

/// Log each review a stranded sweep changed, and hand the executed ones to the stop clean-up.
fn note_recovered(rows: &[crate::indexer::store::PendingConfirmation]) {
    for p in rows {
        tracing::warn!(pending_id = %p.id, machine = %p.machine, status = %p.status, "a review left open got its status from the ledger");
        #[cfg(feature = "write")]
        if p.status == "executed" {
            crate::pipeline::note_recovered_execution(p);
            crate::pipeline::reviewed_send_done();
        }
    }
}

pub fn spawn(
    settings: Arc<std::sync::RwLock<Settings>>,
    providers: Arc<std::sync::RwLock<Providers>>,
    libraries: Arc<std::sync::RwLock<Arc<BTreeMap<String, InstructionLibrary>>>>,
    store: Arc<Mutex<IndexerStore>>,
    statuses: PollStatusMap,
    // The signer, read live on every poll: the operator address for operator-gated
    // valuation reads, and the operator wallet so a CCTP burn claims itself within a
    // poll interval. The only thing this loop can sign is `receiveMessage` to
    // Circle's code-verified transmitter (`bridges::cctp_submit`, which takes no
    // target and no calldata from any caller); the recipient is fixed inside Circle's
    // signed message and the call is permissionless.
    signer: LiveSigner,
    #[cfg(feature = "write")] pipeline: Option<
        Arc<std::sync::RwLock<crate::pipeline::PipelineCtx>>,
    >,
) {
    let (interval, heartbeat_dir) = {
        let s = settings.read().unwrap();
        (
            s.mcp.poll_interval_s,
            crate::reliability::heartbeat_dir_in(&s.state_dir()),
        )
    };
    // Before anything waits on the network: a review claimed from here on is being sent by this
    // process ([`sweep_stranded_at_start`]).
    let started_unix = Utc::now().timestamp();
    tokio::spawn(async move {
        tracing::info!(interval_s = interval, "portfolio poller started");
        // Reconcile on restart (once, before the loop): re-resolve pending operations
        // against chain state so an in-flight op is never lost.
        {
            let s = settings.read().unwrap().clone();
            let p = providers.read().unwrap().clone();
            // Boot runs only the network-free rules (reviews, lost sends, orphan holds);
            // the practice-run proof needs the chain, so it runs in its own bounded
            // background task and boot never waits on it. The first start of a new build
            // checks the database.
            if let Some(damage) =
                crate::indexer::integrity::check_on_upgrade(&store.lock().unwrap())
            {
                tracing::error!("{damage}");
            }
            // Before any thinning, legacy practice seeds are marked while their live
            // readings still exist.
            #[cfg(feature = "write")]
            crate::pipeline::mark_legacy_rehearsal_seeds(
                &store,
                &s.mcp.position_index_db,
                s.machines.keys().cloned(),
            );
            let audit = crate::upgrade_011::boot(&store, &s, Utc::now().timestamp()).await;
            crate::upgrade_011::spawn_background(store.clone(), settings.clone(), audit);
            let _ =
                crate::reliability::reconcile_pending(&store, &p, &s, Utc::now().timestamp()).await;
        }
        match sweep_stranded_at_start(&store.lock().unwrap(), started_unix, Utc::now().timestamp())
        {
            Ok(recovered) => {
                note_recovered(&recovered);
            }
            Err(e) => tracing::warn!(error = %e, "stranded-executing sweep failed"),
        }
        // ...and periodically thereafter: `never_broadcast` requires the operator's
        // nonce to stay unconsumed across two reads NONCE_UNCONSUMED_CONFIRM_S apart,
        // which a single boot pass cannot do. (The bridge resolver has its own pass below.)
        // After the boot pass, three loops share the handles so a hung machine
        // snapshot cannot stall CCTP claims, veto auto-execute, reconcile or the heartbeat.
        let snapshot_settings = settings.clone();
        let snapshot_providers = providers.clone();
        let snapshot_libraries = libraries.clone();
        let snapshot_store = store.clone();
        let snapshot_statuses = statuses.clone();
        let snapshot_hb = heartbeat_dir.clone();
        let snapshot_signer = signer.clone();
        #[cfg(feature = "write")]
        let snapshot_pipeline = pipeline.clone();
        let snapshot = async move {
            // When each Safe's old readings were last thinned (once a day, see
            // integrity::THIN_EVERY_S).
            let mut last_thinned: BTreeMap<String, i64> = BTreeMap::new();
            // When each Safe's spot check / refresh last ran.
            let mut last_spot: BTreeMap<String, i64> = BTreeMap::new();
            let mut last_refresh: BTreeMap<String, i64> = BTreeMap::new();
            let mut early_reads: BTreeMap<String, EarlyReads> = BTreeMap::new();
            loop {
                let settings = snapshot_settings.read().unwrap().clone();
                let providers = snapshot_providers.read().unwrap().clone();
                let libraries = snapshot_libraries.read().unwrap().clone();
                {
                    let expired = snapshot_store
                        .lock()
                        .unwrap()
                        .expire_due_pending(Utc::now().timestamp())
                        .unwrap_or_default();
                    for p in &expired {
                        tracing::info!(pending_id = %p.id, machine = %p.machine, "pending review expired unresolved");
                    }
                }
                // The Safes a fleet-wide limit reads for another Safe's action keep their cadence.
                #[cfg(feature = "write")]
                let feeding = snapshot_pipeline
                    .as_ref()
                    .and_then(|p| p.read().ok().map(|c| c.mandates.clone()))
                    .and_then(|m| m.active_global())
                    .map(|g| {
                        limit_feeding_safes(&g.mandate.safes, |s| settings.machines.contains_key(s))
                    })
                    .unwrap_or_default();
                #[cfg(not(feature = "write"))]
                let feeding = std::collections::BTreeSet::<String>::new();
                for (name, cfg) in &settings.machines {
                    let now = Utc::now().timestamp();
                    // The agent's own polling pace schedules only the portfolio/history/value
                    // refresh. The send-gate spot check and the budget reconciliation stay on the
                    // base interval (`interval`) in every mode.
                    let mode_cadence = crate::rpc_usage::background_interval_s(
                        settings.mcp.poll_interval_set,
                        interval,
                        crate::rpc_usage::effective_mode(
                            &snapshot_store.lock().unwrap(),
                            settings.mcp.rpc_usage_mode,
                        ),
                    );
                    let cadence = mode_cadence;
                    let step = cadence.min(interval);
                    let due = snapshot_statuses
                        .lock()
                        .unwrap()
                        .get(name)
                        .map(|s| s.next_poll_unix <= now)
                        .unwrap_or(true);
                    // Another Safe's limit counts this reading: a transfer it can't count is read
                    // for now, not at the next regular reading.
                    let misses_a_transfer = feeding.contains(name)
                        && {
                            let failures = snapshot_statuses
                                .lock()
                                .unwrap()
                                .get(name)
                                .map_or(0, |s| s.consecutive_failures);
                            let last = last_refresh.get(name).copied();
                            early_reads.entry(name.clone()).or_default().due(now, last, failures, || {
                            let saved = snapshot_store.lock().unwrap().latest_snapshot(name);
                            matches!(saved, Ok(Some(row)) if crate::portfolio::reading_misses_a_transfer(
                                &snapshot_store,
                                &row,
                                &cfg.chain,
                            ))
                        })
                        };
                    if !due && !misses_a_transfer {
                        continue;
                    }
                    let saved_at = snapshot_store
                        .lock()
                        .unwrap()
                        .latest_snapshot(name)
                        .ok()
                        .flatten()
                        .map(|r| r.ts_unix);
                    let last = last_read(last_refresh.get(name).copied(), saved_at);
                    let (spot_due, by_cadence) =
                        gates(now, last_spot.get(name).copied(), last, interval, cadence);
                    // On demand, plus the hourly history sample, unless a fleet-wide limit counts this Safe's reading.
                    let refresh_due = misses_a_transfer
                        || background_reading_due(now, last, by_cadence, feeding.contains(name));
                    if !spot_due && !refresh_due {
                        let mut st = snapshot_statuses.lock().unwrap();
                        st.entry(name.clone()).or_default().next_poll_unix = now + step as i64;
                        continue;
                    }
                    if spot_due {
                        last_spot.insert(name.clone(), now);
                    }
                    if refresh_due {
                        last_refresh.insert(name.clone(), now);
                    }
                    let name = name.clone();
                    let cfg = cfg.clone();
                    let lib = libraries.clone();
                    let providers = providers.clone();
                    let store = snapshot_store.clone();
                    // The spot check runs on its own, before the reading, so a reading that fails
                    // or stalls cannot skip it. Every read inside it is bounded.
                    let spot = match providers.get(&cfg.chain) {
                        Ok(provider) if spot_due && !cfg.safe.is_zero() => {
                            let balances = store
                                .lock()
                                .unwrap()
                                .latest_snapshot(&name)
                                .ok()
                                .flatten()
                                .map(|r| r.balances_json);
                            // A Safe no longer set up never keeps this network paused. Judged by the
                            // config on disk now, not this process's snapshot; unreadable: nothing dropped.
                            if let Ok(current) =
                                crate::settings::Settings::load_allowing_no_safes_from(
                                    &settings.config_path(),
                                )
                            {
                                crate::onboard::reference_rpc::forget_unconfigured(
                                    &settings.state_dir(),
                                    &cfg.chain,
                                    &crate::onboard::reference_rpc::configured_safe_addresses(
                                        &current, &cfg.chain,
                                    ),
                                );
                            }
                            Some(
                                crate::onboard::reference_rpc::spot_check_safe(
                                    &settings.state_dir(),
                                    &cfg.chain,
                                    provider,
                                    cfg.safe,
                                    cfg.module,
                                    balances.as_deref(),
                                    &crate::onboard::reference_rpc::binding(
                                        &settings
                                            .rpc_urls
                                            .get(&cfg.chain)
                                            .map(|e| e.list())
                                            .unwrap_or_default(),
                                        cfg.module,
                                    ),
                                    // The `[fork]` timing.
                                    crate::onboard::reference_reads::Tuning::from_fork(
                                        &settings.fork,
                                    ),
                                )
                                .await,
                            )
                        }
                        _ => None,
                    };
                    // Read now, not at start: a signer set up after the process started is used from this poll on.
                    let operator = snapshot_signer.read_operator(&cfg);
                    let poll = async {
                        let lib = lib
                            .get(&name)
                            .ok_or_else(|| crate::Error::UnknownMachine(name.clone()))?;
                        let provider = providers.get(&cfg.chain)?;
                        if refresh_due {
                            refresh_snapshot_with_event_chunk(
                                &name,
                                &cfg,
                                lib,
                                provider,
                                providers.endpoints(&cfg.chain).unwrap_or(&[]),
                                operator,
                                &store,
                                interval,
                                &[],
                                settings.mcp.event_chunk_size,
                            )
                            .await?;
                        }
                        {
                            use crate::broadcast_outcome::ReceiptProbe;
                            use alloy::providers::Provider;
                            let unresolved = store
                                .lock()
                                .unwrap()
                                .unresolved_executions(&name)
                                .unwrap_or_default();
                            let mut receipts = std::collections::BTreeMap::new();
                            for ex in &unresolved {
                                let Some(tx) = &ex.tx_hash else { continue };
                                let probe = match tx.parse() {
                                    Ok(parsed) => {
                                        match provider.get_transaction_receipt(parsed).await {
                                            Ok(Some(rc)) => {
                                                ReceiptProbe::Mined(rc.status(), rc.block_number)
                                            }
                                            Ok(None) => ReceiptProbe::Absent,
                                            Err(e) => {
                                                tracing::warn!(machine = %name, tx = %tx, error = %e, "receipt read failed during budget reconciliation — the row stays unresolved rather than ageing into `lost`");
                                                ReceiptProbe::Unreadable
                                            }
                                        }
                                    }
                                    Err(_) => ReceiptProbe::Unreadable,
                                };
                                receipts.insert(tx.clone(), probe);
                            }
                            let n = crate::indexer::event_sync::reconcile_dropped_budget(
                                &store,
                                &name,
                                Utc::now().timestamp(),
                                1_800,
                                |tx| {
                                    receipts
                                        .get(tx)
                                        .copied()
                                        .unwrap_or(ReceiptProbe::Unreadable)
                                },
                            )
                            .unwrap_or(0);
                            if n > 0 {
                                tracing::info!(machine = %name, reconciled = n, "budget reconciliation applied");
                            }
                        }
                        Ok::<_, crate::Error>(())
                    };
                    let result = tokio::time::timeout(
                        Duration::from_secs(MACHINE_POLL_TIMEOUT_S),
                        std::panic::AssertUnwindSafe(poll).catch_unwind(),
                    )
                    .await;
                    // A reading the configured connection failed, while a reference answered,
                    // pauses. A network failure on the configured side (rate limit, timeout or
                    // stall, refused or reset connection, DNS) is not a disagreement and changes
                    // nothing; actions still confirm their facts one by one.
                    // The panic payload in `result` is not Sync: copy the failure's words out
                    // before awaiting.
                    let failed = match &result {
                        Ok(Ok(Err(crate::Error::Rpc(why)))) => Some(why.clone()),
                        _ => None,
                    };
                    if let (Some(why), Some(spot), Ok(provider)) =
                        (failed, &spot, providers.get(&cfg.chain))
                    {
                        record_failed_reading(
                            provider,
                            &settings.state_dir(),
                            &store,
                            &name,
                            &cfg,
                            spot,
                            &why,
                        )
                        .await;
                    }
                    // Once a day, readings older than the retention window are thinned to the last
                    // of each UTC day (30 days by default; "off" keeps every reading).
                    let thin_now = Utc::now().timestamp();
                    if matches!(result, Ok(Ok(Ok(_))))
                        && crate::indexer::integrity::thin_due(
                            last_thinned.get(&name).copied(),
                            thin_now,
                        )
                    {
                        last_thinned.insert(name.clone(), thin_now);
                        let retention = crate::indexer::integrity::effective_retention(
                            &store.lock().unwrap(),
                            settings.mcp.snapshot_retention_days,
                        );
                        if let Some(cutoff) =
                            crate::indexer::integrity::retention_cutoff(retention.days(), thin_now)
                        {
                            // One linear pass off the async loop (spawn_blocking), the store lock taken for
                            // one short step at a time so a send never waits behind a long delete.
                            let mut removed = 0usize;
                            let mut cursor = crate::indexer::store::ThinCursor::default();
                            while !cursor.done {
                                let step_store = store.clone();
                                let step_name = name.clone();
                                let mut step_cursor = cursor.clone();
                                let step = tokio::task::spawn_blocking(move || {
                                    let n = step_store.lock().unwrap().thin_snapshots_step(
                                        &step_name,
                                        cutoff,
                                        crate::indexer::integrity::THIN_BUCKET_S,
                                        crate::indexer::store::THIN_BATCH_ROWS,
                                        &mut step_cursor,
                                    );
                                    (n, step_cursor)
                                })
                                .await;
                                match step {
                                    Ok((Ok(n), next)) => {
                                        removed += n;
                                        cursor = next;
                                    }
                                    Ok((Err(e), _)) => {
                                        tracing::warn!(machine = %name, error = %e, "old readings could not be thinned");
                                        break;
                                    }
                                    Err(e) => {
                                        tracing::warn!(machine = %name, error = %e, "old readings could not be thinned");
                                        break;
                                    }
                                }
                            }
                            // Hyperliquid Core readings follow the same rule; at most one an hour, so one step.
                            let core_store = store.clone();
                            let core_name = name.clone();
                            match tokio::task::spawn_blocking(move || {
                                core_store.lock().unwrap().thin_core_points(
                                    &core_name,
                                    cutoff,
                                    crate::indexer::integrity::THIN_BUCKET_S,
                                )
                            })
                            .await
                            {
                                Ok(Ok(n)) => removed += n,
                                Ok(Err(e)) => {
                                    tracing::warn!(machine = %name, error = %e, "old readings could not be thinned")
                                }
                                Err(e) => {
                                    tracing::warn!(machine = %name, error = %e, "old readings could not be thinned")
                                }
                            }
                            if removed > 0 {
                                tracing::info!(machine = %name, removed, "old readings thinned to one a day");
                            }
                        }
                    }
                    let connection_failed = match &result {
                        Err(_elapsed) => true,
                        Ok(Ok(Err(e))) => failed_on_the_connection(&e.to_string()),
                        _ => false,
                    };
                    let no_module = match providers.get(&cfg.chain) {
                        Ok(p) => read_no_module(p, &cfg, connection_failed).await,
                        Err(_) => None,
                    };
                    let look = match (&no_module, providers.get(&cfg.chain)) {
                        (Some(_), Ok(p)) => {
                            let now = Utc::now().timestamp();
                            let last = snapshot_statuses
                                .lock()
                                .unwrap()
                                .get(&name)
                                .and_then(|s| s.left_out_look.clone());
                            if super::left_out::due(last.as_ref(), &cfg, now) {
                                Some(super::left_out::look(p, &cfg, now).await)
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };
                    let mut st = snapshot_statuses.lock().unwrap();
                    let entry = st.entry(name.clone()).or_default();
                    entry.no_module = no_module;
                    if look.is_some() {
                        entry.left_out_look = look;
                    }
                    let now = Utc::now().timestamp();
                    match result {
                        Ok(Ok(Ok(_))) => {
                            // Only a reading says the connection answered; a poll that ran the spot check
                            // and the reconciliation alone leaves the last reading's outcome as it was.
                            if refresh_due {
                                entry.consecutive_failures = 0;
                                entry.rpc_unreachable = false;
                                entry.last_error = None;
                                entry.last_success_unix = Some(now);
                            }
                            entry.next_poll_unix = now + step as i64;
                        }
                        Ok(Ok(Err(e))) => {
                            entry.consecutive_failures += 1;
                            entry.rpc_unreachable = matches!(e, crate::Error::Rpc(_));
                            entry.last_error = Some(e.to_string());
                            entry.next_poll_unix =
                                now + backoff_delay(step, entry.consecutive_failures) as i64;
                            tracing::warn!(machine = %name, failures = entry.consecutive_failures, error = %poll_failure_log_error(&e), "poll failed; backing off");
                        }
                        Ok(Err(_panic)) => {
                            entry.consecutive_failures += 1;
                            entry.rpc_unreachable = false;
                            entry.last_error = Some("poller panicked".into());
                            entry.next_poll_unix =
                                now + backoff_delay(step, entry.consecutive_failures) as i64;
                            tracing::error!(machine = %name, "poll panicked; backing off");
                        }
                        Err(_elapsed) => {
                            entry.consecutive_failures += 1;
                            // An unanswered poll is the connection's to explain.
                            entry.rpc_unreachable = true;
                            entry.last_error = Some(format!(
                                "machine poll exceeded {MACHINE_POLL_TIMEOUT_S}s — abandoned so CCTP/veto/heartbeat keep running"
                            ));
                            entry.next_poll_unix =
                                now + backoff_delay(step, entry.consecutive_failures) as i64;
                            tracing::warn!(machine = %name, "poll exceeded {MACHINE_POLL_TIMEOUT_S}s; backing off");
                        }
                    }
                }
                crate::reliability::beat(&snapshot_hb, "mcp", Utc::now().timestamp());
                tokio::time::sleep(CYCLE_SLEEP).await;
            }
        };

        let bridge_settings = settings.clone();
        let bridge_providers = providers.clone();
        let bridge_store = store.clone();
        #[cfg(feature = "write")]
        let bridge_signer = signer.clone();
        let bridges = async move {
            let mut last_reconcile = Utc::now().timestamp();
            loop {
                let settings = bridge_settings.read().unwrap().clone();
                let providers = bridge_providers.read().unwrap().clone();
                #[cfg(feature = "write")]
                let bridge_wallet = bridge_signer.cctp_claim_wallet();
                crate::bridges::resolve::poll_pending(
                    &bridge_store,
                    &providers,
                    &settings,
                    #[cfg(feature = "write")]
                    bridge_wallet.as_ref(),
                    #[cfg(not(feature = "write"))]
                    None,
                    Utc::now().timestamp(),
                )
                .await;
                let now_ts = Utc::now().timestamp();
                if now_ts - last_reconcile >= RECONCILE_INTERVAL_S {
                    last_reconcile = now_ts;
                    let _ = crate::reliability::reconcile_pending(
                        &bridge_store,
                        &providers,
                        &settings,
                        now_ts,
                    )
                    .await;
                    // Failed attempts a week old leave the incomplete list.
                    if let Ok(store) = bridge_store.lock()
                        && let Ok(n) = crate::reliability::settle_stale(&store, now_ts)
                        && n > 0
                    {
                        tracing::info!(settled = n, "failed attempts older than a week settled");
                    }
                    if let Ok(recovered) = bridge_store
                        .lock()
                        .unwrap()
                        .sweep_stranded_executing(now_ts - 1_800, now_ts)
                    {
                        note_recovered(&recovered);
                    }
                    let saved = bridge_store.lock().unwrap().save_unsaved();
                    if saved > 0 {
                        tracing::info!(saved, "results that could not be saved earlier are saved");
                    }
                    if let Ok(settled) = bridge_store.lock().unwrap().settle_open_reviews(now_ts) {
                        note_recovered(&settled);
                    }
                }
                tokio::time::sleep(CYCLE_SLEEP).await;
            }
        };

        #[cfg(feature = "write")]
        let veto = {
            let store = store.clone();
            async move {
                let mut warned = std::collections::BTreeSet::new();
                loop {
                    let pipeline = pipeline.as_ref().map(|p| p.read().unwrap().clone());
                    if let Some(ctx) = &pipeline {
                        let due = store
                            .lock()
                            .unwrap()
                            .due_veto_reviews(Utc::now().timestamp())
                            .unwrap_or_default();
                        for item in due {
                            if !veto_runnable(&item, ctx.settings.mcp.dev_mode, &mut warned) {
                                continue;
                            }
                            tracing::info!(pending_id = %item.id, machine = %item.machine, "veto window elapsed; executing");
                            let resolution = crate::pipeline::ReviewResolution::veto_elapsed();
                            match tokio::time::timeout(
                                Duration::from_secs(300),
                                crate::pipeline::run_confirmed(ctx, &item.id, &resolution),
                            )
                            .await
                            {
                                Ok(Ok(r)) => {
                                    tracing::info!(pending_id = %item.id, status = %r.status, "veto-window review executed")
                                }
                                Ok(Err(e)) => {
                                    tracing::warn!(pending_id = %item.id, error = %e, "veto-window execution failed")
                                }
                                Err(_) => {
                                    tracing::warn!(pending_id = %item.id, "veto-window execution exceeded 300s — abandoned by the poller; the stranded sweep recovers it from the ledger")
                                }
                            }
                        }
                    }
                    tokio::time::sleep(CYCLE_SLEEP).await;
                }
            }
        };

        // DIA-3417: orders and fills on a HyperEVM Safe's Hyperliquid account that Orbit didn't
        // send, once a minute per Safe where Hyperliquid lists one of Orbit's wallets.
        #[cfg(feature = "write")]
        let hl_watch = {
            let settings = settings.clone();
            let store = store.clone();
            let signer = signer.clone();
            let providers = providers.clone();
            async move {
                // Safes whose orders sent before 0.1.18 were looked up this run (once per start).
                let mut backfilled = std::collections::HashSet::new();
                loop {
                    let (state, safes) = {
                        let s = settings.read().unwrap();
                        let state = s.state_dir();
                        #[allow(clippy::type_complexity)]
                        let safes: Vec<(
                            String,
                            String,
                            alloy::primitives::Address,
                            Option<alloy::primitives::Address>,
                        )> = s
                            .machines
                            .iter()
                            .filter(|(_, c)| {
                                crate::chain::chain_id_for(&c.chain)
                                    == Some(crate::watchdog_hyperliquid::CHAIN_ID)
                                    && !c.safe.is_zero()
                            })
                            .map(|(name, c)| {
                                (
                                    name.clone(),
                                    c.chain.clone(),
                                    c.safe,
                                    signer.read_operator(c),
                                )
                            })
                            .collect();
                        (state, safes)
                    };
                    for (machine, chain, safe, operator) in safes {
                        let keys = crate::hl_key::keys(&state, safe);
                        if keys.is_empty() && operator.is_none() {
                            continue;
                        }
                        let now_ms = u64::try_from(Utc::now().timestamp_millis()).unwrap_or(0);
                        // A module send's block time, read once per send (the monitor keeps it).
                        let provider = providers.read().unwrap().get(&chain).ok().cloned();
                        let block_ms = |number: u64| {
                            let provider = provider.clone();
                            async move {
                                use alloy::providers::Provider;
                                let block =
                                    provider?.get_block_by_number(number.into()).await.ok()??;
                                block.header.timestamp.checked_mul(1000)
                            }
                        };
                        // Before this Safe's first check: give orders an earlier version sent their
                        // order block, so the check knows them (in this watch task; bounded; local writes only).
                        // Until nothing is left past the per-start cap or time budget (next cycle).
                        if !backfilled.contains(&safe) {
                            let since =
                                crate::hl_monitor::load_watch(&state, safe).map_or(i64::MAX, |w| {
                                    i64::try_from(w.since_ms.min(w.fills_from_ms) / 1000)
                                        .unwrap_or(i64::MAX)
                                        - crate::tools::perp_order::CORE_PROCESSING_DELAY_S
                                });
                            let provider = provider.clone();
                            let out = crate::core_order_backfill::run(
                                &state,
                                &store,
                                &machine,
                                safe,
                                since,
                                crate::core_order_backfill::BUDGET,
                                |hash| {
                                    let provider = provider.clone();
                                    async move {
                                        use alloy::providers::Provider;
                                        let r = provider?
                                            .get_transaction_receipt(hash)
                                            .await
                                            .ok()??;
                                        Some(crate::core_order_backfill::Mined {
                                            success: r.status(),
                                            block: r.block_number,
                                            logs: r.inner.logs().to_vec(),
                                        })
                                    }
                                },
                            )
                            .await;
                            if out.left == 0 && out.waiting == 0 {
                                backfilled.insert(safe);
                            }
                        }
                        match crate::hl_monitor::check(
                            &state, &store, &machine, safe, &keys, operator, now_ms, block_ms,
                        )
                        .await
                        {
                            Ok(_) => {}
                            Err(why) => {
                                crate::hl_monitor::record_cant_check(&state, safe, now_ms);
                                tracing::debug!(%machine, why, "Hyperliquid order check did not run");
                            }
                        }
                    }
                    tokio::time::sleep(Duration::from_secs(
                        crate::watchdog_hyperliquid::READ_EVERY_S.unsigned_abs(),
                    ))
                    .await;
                }
            }
        };

        tracing::info!(
            interval_s = interval,
            "portfolio poller loops started (snapshot / bridges / veto / hyperliquid watch)"
        );
        #[cfg(feature = "write")]
        tokio::join!(snapshot, bridges, veto, hl_watch);
        #[cfg(not(feature = "write"))]
        tokio::join!(snapshot, bridges);
    });
}

/// Whether Orbit has ever read this Safe's module successfully: a saved reading
/// (only a successful read writes one) or a discovered deploy block says so. Local only.
pub(crate) fn module_seen_created(store: &crate::indexer::IndexerStore, machine: &str) -> bool {
    matches!(store.latest_snapshot(machine), Ok(Some(_)))
        || crate::indexer::event_sync::cached_deploy_block(store, machine).is_some()
}

/// Said wherever a Safe that was never set up is listed.
pub(crate) const NEVER_SET_UP: &str = "This wallet was never set up with Orbit, so Orbit can't read it or send from it. A new wallet from setup works with everything.";

/// Whether this Safe was never set up here: its configuration names no module, and neither a saved
/// reading, a recorded start block nor a setup record says it ever had one. Local only. Anything
/// that can't be read answers `false`, so the Safe keeps every rule of one that was set up.
///
/// Known gap: the reading and the start block are kept by configured name. A Safe set up elsewhere,
/// removed and added again by hand under a new name with no module, counts as never set up. Then
/// only its own failed reading goes unrecorded; a real disagreement still pauses, and it can't send.
pub(crate) fn never_set_up(
    store: &crate::indexer::IndexerStore,
    state_dir: &std::path::Path,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
) -> bool {
    use crate::indexer::event_sync::{deploy_cache_key, deploy_checked_key};
    cfg.module.is_zero()
        && cfg.deploy_block.is_none()
        && matches!(store.latest_snapshot(machine), Ok(None))
        && [deploy_cache_key(machine), deploy_checked_key(machine)]
            .iter()
            .all(|key| matches!(store.get_flag(key), Ok(None)))
        && crate::onboard::quick_setup::Store::new(state_dir.join("quick-setup"))
            .module_recorded_for(&cfg.chain, cfg.safe)
            == Ok(false)
}

/// A reading the configured connection failed pauses its network
/// (`record_reading_failure`), except while the Safe's module waits for the
/// owner's setup batch: never read, recorded as created by that batch, not enabled
/// by the Safe, and no code there now
/// ([`crate::onboard::quick_setup::module_pending_in_owner_batch`]).
///
/// A Safe that was never set up ([`never_set_up`]) has no module to read. That its reading fails
/// says nothing about the network connection, so nothing is recorded. A difference the background
/// check finds on it is recorded by that check and still pauses the network. A pause an earlier
/// version saved for its failed reading lifts at the next background check that agrees, never
/// without one: a disagreement seen just before the failure is kept under the same entry.
pub(crate) async fn record_failed_reading<P>(
    provider: &P,
    state_dir: &std::path::Path,
    store: &Mutex<crate::indexer::IndexerStore>,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    spot: &crate::onboard::reference_rpc::SpotOutcome,
    why: &str,
) where
    P: alloy::providers::Provider<alloy::network::Ethereum>,
{
    let (seen, never_set_up) = {
        let store = store.lock().unwrap();
        (
            module_seen_created(&store, machine),
            never_set_up(&store, state_dir, machine, cfg),
        )
    };
    if never_set_up {
        tracing::info!(
            machine,
            "this Safe was never set up; there is no module to read"
        );
        return;
    }
    if !seen
        && crate::onboard::quick_setup::module_pending_in_owner_batch(
            provider, state_dir, &cfg.chain, cfg.safe, cfg.module, None,
        )
        .await
    {
        tracing::info!(
            machine,
            "module waits for the owner's setup batch; nothing to read yet"
        );
        super::clear_refresh_failure(machine);
        return;
    }
    // Its lock wait runs off the async workers.
    let (state_dir, chain, safe, spot, why) = (
        state_dir.to_path_buf(),
        cfg.chain.clone(),
        cfg.safe,
        spot.clone(),
        why.to_string(),
    );
    let _ = tokio::task::spawn_blocking(move || {
        crate::onboard::reference_rpc::record_reading_failure(&state_dir, &chain, safe, &spot, &why)
    })
    .await;
}

#[cfg(test)]
mod spot_gate_tests {
    use super::gates;
    use crate::rpc_usage::{RpcUsageMode, background_interval_s};

    /// Walk one Safe through ten minutes of 5-second cycles and count how often
    /// each job runs in a mode.
    fn runs(mode: RpcUsageMode) -> (usize, usize) {
        let base = 60;
        let cadence = background_interval_s(false, base, mode);
        let (mut spot, mut refresh) = (None, None);
        let (mut spots, mut refreshes) = (0, 0);
        for now in (0..600).step_by(5) {
            let (s, r) = gates(now, spot, refresh, base, cadence);
            if s {
                spot = Some(now);
                spots += 1;
            }
            if r {
                refresh = Some(now);
                refreshes += 1;
            }
        }
        (spots, refreshes)
    }

    #[test]
    fn the_spot_check_keeps_the_base_pace_in_every_mode() {
        let (low_spot, low_refresh) = runs(RpcUsageMode::Low);
        let (med_spot, med_refresh) = runs(RpcUsageMode::Medium);
        let (high_spot, high_refresh) = runs(RpcUsageMode::High);
        assert_eq!(low_spot, med_spot);
        assert_eq!(high_spot, med_spot);
        assert_eq!(med_spot, 10);
        // Only the refresh follows the mode.
        assert_eq!((low_refresh, med_refresh, high_refresh), (2, 10, 30));
    }
}

#[cfg(test)]
mod reconcile_cadence_tests {
    /// `never_broadcast` needs the nonce unconsumed across two reconcile passes at
    /// least NONCE_UNCONSUMED_CONFIRM_S apart, so the reconcile cadence must be shorter than that window.
    #[test]
    fn the_reconcile_cadence_can_actually_satisfy_the_two_read_bound() {
        let cadence = super::RECONCILE_INTERVAL_S;
        let window = crate::reliability::NONCE_UNCONSUMED_CONFIRM_S;
        assert!(cadence > 0, "a zero cadence would hammer the RPC");
        assert!(
            cadence * 2 <= window,
            "two reconcile passes ({cadence}s apart) must fit inside the {window}s confirmation \
             window, or never_broadcast is unreachable"
        );
    }

    #[test]
    fn a_machine_poll_timeout_outlasts_one_rpc_and_does_not_eat_the_veto_bound() {
        const {
            assert!(
                super::MACHINE_POLL_TIMEOUT_S > 30,
                "must outlast the 30s chain-RPC deadline"
            );
            assert!(
                super::MACHINE_POLL_TIMEOUT_S < 300,
                "must not be the veto-window bound — that lives on a different task"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::providers::{Provider as _, ProviderBuilder, mock::Asserter};

    /// An approval made on the owner page while the start-up checks still read the network keeps its
    /// review; only one claimed before this start goes back to waiting.
    #[test]
    fn the_start_up_sweep_leaves_a_review_claimed_since_the_start() {
        let d = tempfile::tempdir().unwrap();
        let store = IndexerStore::open(&d.path().join("index.sqlite3")).unwrap();
        for id in ["before", "since"] {
            store
                .insert_pending(&crate::indexer::store::PendingConfirmation {
                    id: id.into(),
                    machine: "m1".into(),
                    call_spec_json: "{}".into(),
                    summary_json: "{}".into(),
                    sim_json: "{}".into(),
                    reason: "above threshold".into(),
                    initiator: "agent".into(),
                    created_unix: 100,
                    expires_unix: 100_000,
                    status: "pending".into(),
                    result_json: None,
                    mode: "explicit_approval".into(),
                    resolve_after: None,
                    target: "dev".into(),
                })
                .unwrap();
        }
        assert!(store.claim_pending("before", 999).unwrap());
        assert!(store.claim_pending("since", 1_000).unwrap());
        let back = sweep_stranded_at_start(&store, 1_000, 1_020).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].id, "before");
        assert!(!store.object_pending("since", None).unwrap(), "being sent");
        // The start is noted before anything waits.
        let src = include_str!("poller.rs");
        let body = &src[src.find("\npub fn spawn(").unwrap()..];
        assert!(body.find("let started_unix").unwrap() < body.find("tokio::spawn(").unwrap());
        assert!(body.find("let started_unix").unwrap() < body.find(".await").unwrap());
    }

    #[cfg(feature = "write")]
    #[test]
    fn the_veto_loop_skips_practice_reviews_outside_dev_mode_and_warns_once() {
        let review = |id: &str, target: &str| crate::indexer::PendingConfirmation {
            id: id.into(),
            machine: "m".into(),
            call_spec_json: "{}".into(),
            summary_json: "{}".into(),
            sim_json: "{}".into(),
            reason: "r".into(),
            initiator: "agent".into(),
            created_unix: 1,
            expires_unix: 2,
            status: "pending".into(),
            result_json: None,
            mode: "veto_window".into(),
            resolve_after: Some(1),
            target: target.into(),
        };
        let mut warned = std::collections::BTreeSet::new();
        assert!(veto_runnable(
            &review("live", "mainnet"),
            false,
            &mut warned
        ));
        assert!(!veto_runnable(&review("p", "dev"), false, &mut warned));
        assert!(!veto_runnable(&review("p", "dev"), false, &mut warned));
        assert_eq!(warned.len(), 1, "warned once per review");
        assert!(
            veto_runnable(&review("p", "dev"), true, &mut warned),
            "developer mode runs it"
        );
    }

    #[test]
    fn backoff_doubles_and_caps() {
        assert_eq!(backoff_delay(60, 0), 60);
        assert_eq!(backoff_delay(60, 1), 120);
        assert_eq!(backoff_delay(60, 2), 240);
        assert_eq!(backoff_delay(60, 3), 480);
        assert_eq!(backoff_delay(60, 4), 900); // capped
        assert_eq!(backoff_delay(60, 30), 900); // no overflow at high counts
    }

    /// The "poll failed; backing off" log loses a provider error's key and private
    /// host, via the same `redact::url` contract as `support_bundle` and `watchdog_runtime`.
    #[test]
    fn the_poll_failure_log_keeps_neither_the_private_host_nor_the_key() {
        struct FakeProviderError(&'static str);
        impl std::fmt::Display for FakeProviderError {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.0)
            }
        }
        let e = FakeProviderError(
            "connect failed: https://base-mainnet.example.invalid/v2/SECRETKEY1234567890",
        );
        let msg = poll_failure_log_error(&e);
        assert!(!msg.contains("SECRETKEY1234567890"), "key leaked: {msg}");
        // A private host can identify the endpoint (or be its credential), so it is not shown.
        assert!(
            !msg.contains("base-mainnet.example.invalid"),
            "a private host must not survive: {msg}"
        );
        assert!(msg.contains("[endpoint]"), "{msg}");
    }

    /// An endpoint is "reachable" only from a successful last read; a failing poll
    /// on the chain makes it unreachable.
    #[test]
    fn reachability_follows_the_last_health_read() {
        let settings = crate::setup::requirements::tests_support::demo_settings(false);
        let chain = settings.machines["demo"].chain.clone();
        let mut statuses = BTreeMap::new();
        assert_eq!(chain_reachability(&settings, &statuses, &chain), None);
        statuses.insert(
            "demo".to_string(),
            PollStatus {
                last_success_unix: Some(1),
                ..Default::default()
            },
        );
        assert_eq!(chain_reachability(&settings, &statuses, &chain), Some(true));
        statuses.get_mut("demo").unwrap().consecutive_failures = 2;
        // A failure that is not the connection (a valuation) never reads "Not reachable".
        assert_eq!(chain_reachability(&settings, &statuses, &chain), Some(true));
        statuses.get_mut("demo").unwrap().rpc_unreachable = true;
        assert_eq!(
            chain_reachability(&settings, &statuses, &chain),
            Some(false)
        );
        assert_eq!(
            chain_reachability(&settings, &statuses, "no-such-chain"),
            None
        );
    }

    /// A wallet that was never set up has no module, so its reading fails with "no code at …" while
    /// the connection answers. Its network is judged by the wallets that are set up.
    #[test]
    fn a_wallet_never_set_up_doesnt_make_its_network_unreachable() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = crate::setup::requirements::tests_support::demo_settings(false);
        settings.state_dir = Some(dir.path().to_path_buf());
        let mut old = settings.machines["demo"].clone();
        old.safe = alloy::primitives::Address::repeat_byte(0x77);
        old.module = alloy::primitives::Address::ZERO;
        old.deploy_block = None;
        let chain = old.chain.clone();
        settings.machines.insert("old-wallet".into(), old);
        let failed = PollStatus {
            consecutive_failures: 4,
            rpc_unreachable: true,
            ..Default::default()
        };
        let mut statuses = BTreeMap::from([("old-wallet".to_string(), failed.clone())]);
        // Alone it says nothing, neither "reachable" nor "not reachable".
        assert_eq!(chain_reachability(&settings, &statuses, &chain), None);
        let read = PollStatus {
            last_success_unix: Some(1),
            ..Default::default()
        };
        statuses.insert("demo".into(), read);
        assert_eq!(chain_reachability(&settings, &statuses, &chain), Some(true));
        // A wallet that is set up still says when the connection is down.
        statuses.insert("demo".into(), failed.clone());
        assert_eq!(
            chain_reachability(&settings, &statuses, &chain),
            Some(false)
        );
        // So does one with a module that Orbit can't confirm as the user's: it can be read.
        settings.machines.remove("old-wallet");
        let guest = settings.machines["demo"].safe;
        let stranger = alloy::primitives::Address::repeat_byte(0x51);
        crate::onboard::connected_safe::mark(dir.path(), 8453, guest, &[stranger]).unwrap();
        assert!(crate::onboard::connected_safe::not_confirmed(
            &settings, "demo"
        ));
        assert!(!crate::onboard::setup_scope::counts_as_set_up(
            &settings,
            &settings.machines["demo"]
        ));
        let statuses = BTreeMap::from([("demo".to_string(), failed)]);
        assert_eq!(
            chain_reachability(&settings, &statuses, &chain),
            Some(false)
        );
    }

    /// A Safe's answer that lists `n` enabled modules.
    fn modules(n: usize) -> String {
        let module = format!("{:0>64}", "cc".repeat(20));
        format!("0x{:0>64}{:0>64}{n:0>64x}{}", "40", "0", module.repeat(n))
    }

    async fn no_module(a: Asserter) -> bool {
        let p = ProviderBuilder::new().connect_mocked_client(a).erased();
        super::has_no_module(&p, alloy::primitives::Address::repeat_byte(0x77)).await
    }

    /// "No module" needs the Safe's whole list and an answer about everything in it.
    #[tokio::test]
    async fn no_module_is_only_said_after_a_full_answer() {
        let a = Asserter::new();
        a.push_success(&modules(0));
        assert!(no_module(a).await, "answered, and empty");
        let a = Asserter::new();
        a.push_failure_msg("connection refused");
        assert!(!no_module(a).await, "the search failed");
        // What one enabled module answers to the four questions.
        let word = format!("0x{:0>64}", "1");
        for (answers, expected, what) in [
            ([false; 4], true, "a module of another kind"),
            ([true; 4], false, "Orbit's module"),
            ([true, false, false, false], false, "it answers in part"),
        ] {
            let a = Asserter::new();
            a.push_success(&modules(1));
            a.push_success(&"0x6001");
            for yes in answers {
                if yes {
                    a.push_success(&word);
                } else {
                    a.push_failure_msg("execution reverted");
                }
            }
            assert_eq!(no_module(a).await, expected, "{what}");
        }
    }

    #[tokio::test]
    async fn a_module_that_gave_no_answer_leaves_it_open() {
        let a = Asserter::new();
        a.push_success(&modules(1));
        a.push_success(&"0x6001");
        for _ in 0..4 {
            a.push_failure_msg("too many requests");
        }
        assert!(!no_module(a).await);
    }

    /// Every module on the first page is of another kind, and there may be a second page.
    #[tokio::test]
    async fn a_list_that_may_go_on_leaves_it_open() {
        let full = crate::onboard::discover::MODULE_PAGE;
        for (n, expected) in [(full - 1, true), (full, false)] {
            let a = Asserter::new();
            a.push_success(&modules(n));
            for _ in 0..n {
                a.push_success(&"0x6001");
                for _ in 0..4 {
                    a.push_failure_msg("execution reverted");
                }
            }
            assert_eq!(no_module(a).await, expected, "{n}");
        }
    }

    /// While the connection is down the Safe isn't asked. "No code at …" is an answer, whatever
    /// digits the block number has.
    #[tokio::test]
    async fn the_modules_are_not_asked_for_while_the_connection_is_down() {
        let settings = crate::setup::requirements::tests_support::demo_settings(false);
        let mut cfg = settings.machines["demo"].clone();
        cfg.module = alloy::primitives::Address::ZERO;
        for (why, down) in [
            ("HTTP error 429 with body: {}", true),
            ("error sending request for url (http://x)", true),
            ("no code at 0x00 at head block 74429345", false),
        ] {
            let a = Asserter::new();
            a.push_success(&modules(0));
            let p = ProviderBuilder::new()
                .connect_mocked_client(a.clone())
                .erased();
            let fact = super::read_no_module(&p, &cfg, super::failed_on_the_connection(why)).await;
            assert_eq!(fact.is_none(), down, "{why}");
            assert_eq!(a.read_q().len(), usize::from(down), "{why}");
        }
    }
}

#[cfg(test)]
mod on_demand_tests {
    use super::{
        EarlyReads, HISTORY_SAMPLE_S, TRANSFER_REREAD_MIN_S, background_reading_due, gates,
        last_read, limit_feeding_safes,
    };
    use crate::rpc_usage::{RpcUsageMode, background_interval_s};

    /// An early reading for a transfer waits a little after the last one, and failing
    /// readings keep their backoff.
    #[test]
    fn an_early_reading_keeps_its_distance_and_the_backoff() {
        let due = |last, failures| EarlyReads::default().due(1_000, last, failures, || true);
        assert!(due(None, 0));
        assert!(!due(Some(1_000 - TRANSFER_REREAD_MIN_S + 1), 0));
        assert!(due(Some(1_000 - TRANSFER_REREAD_MIN_S), 0));
        assert!(!due(None, 1));
        assert!(!EarlyReads::default().due(1_000, None, 0, || false));
    }

    /// An endpoint stuck at an old block: every reading misses the transfer. The early ones thin
    /// out instead of repeating every few seconds. An ordinary reading that counts the transfer
    /// ends that at once, so the next transfer is read for after the short wait again.
    #[test]
    fn early_readings_thin_out_while_stuck_and_start_over_once_counted() {
        let (mut early, mut last, mut waits) = (EarlyReads::default(), 0i64, Vec::new());
        for now in (0..=3_600).step_by(5) {
            if early.due(now, Some(last), 0, || true) {
                waits.push(now - last);
                last = now;
            }
        }
        assert_eq!(waits, [15, 30, 60, 120, 240, 480, 960], "in one hour");

        // Another transfer while still stuck keeps the long wait.
        assert!(!early.due(last + 1_800, Some(last), 0, || true));
        // An ordinary reading counts them, seen in the next cycle, long before the wait is over.
        let ordinary = last + 1_810;
        assert!(!early.due(ordinary + 5, Some(ordinary), 0, || false));
        assert!(!early.due(ordinary + 10, Some(ordinary), 0, || true));
        assert!(early.due(ordinary + 15, Some(ordinary), 0, || true));
    }

    /// `hours` of 5-second cycles for one idle Safe (nobody asks), starting
    /// `offset` seconds into an hour: how many spot checks, background
    /// readings and polls (each poll also runs the budget reconciliation) the
    /// loop runs.
    fn walk(mode: RpcUsageMode, feeds: bool, hours: i64, offset: i64) -> (usize, usize, usize) {
        let base = 60;
        let cadence = background_interval_s(false, base, mode);
        let (mut spot, mut refresh) = (None, None);
        let (mut spots, mut refreshes, mut polls) = (0, 0, 0);
        for now in (offset..offset + hours * 3_600).step_by(5) {
            let (s, by_cadence) = gates(now, spot, refresh, base, cadence);
            let r = background_reading_due(now, refresh, by_cadence, feeds);
            if s {
                spot = Some(now);
                spots += 1;
            }
            if r {
                refresh = Some(now);
                refreshes += 1;
            }
            if s || r {
                polls += 1;
            }
        }
        (spots, refreshes, polls)
    }

    fn idle_walk(mode: RpcUsageMode, feeds: bool) -> (usize, usize, usize) {
        walk(mode, feeds, 2, 0)
    }

    /// One reading in every clock hour, never two, never none: the hourly
    /// history keeps every point it had.
    #[test]
    fn every_clock_hour_gets_exactly_one_history_reading() {
        for offset in [0, 7, 1_799, 3_599] {
            let (_, refreshes, _) = walk(RpcUsageMode::Medium, false, 100, offset);
            assert!(
                (100..=101).contains(&refreshes),
                "offset {offset}: {refreshes}"
            );
        }
        assert_eq!(HISTORY_SAMPLE_S, 3_600, "get_history's finest bucket");
    }

    /// No background portfolio reading while idle beyond the hourly history
    /// sample, in every mode.
    #[test]
    fn an_idle_safe_is_read_once_an_hour_in_every_mode() {
        for mode in [RpcUsageMode::Low, RpcUsageMode::Medium, RpcUsageMode::High] {
            let (_, refreshes, _) = idle_walk(mode, false);
            assert_eq!(refreshes, 2, "{mode:?}: at start and after an hour");
        }
    }

    /// The protective checks keep the base interval: the spot check and the
    /// poll that carries the budget reconciliation run every 60 s whatever
    /// the portfolio cadence.
    #[test]
    fn the_spot_check_and_reconciliation_keep_their_base_pace() {
        for mode in [RpcUsageMode::Low, RpcUsageMode::Medium, RpcUsageMode::High] {
            let (spots, _, polls) = idle_walk(mode, false);
            assert_eq!(spots, 120, "{mode:?}");
            assert!(polls >= 120, "{mode:?}");
        }
    }

    /// A Safe a fleet-wide limit counts for another Safe keeps the mode's
    /// cadence.
    #[test]
    fn a_safe_a_global_limit_reads_keeps_its_cadence() {
        assert_eq!(idle_walk(RpcUsageMode::Medium, true).1, 120);
        assert_eq!(idle_walk(RpcUsageMode::High, true).1, 360);
        assert_eq!(idle_walk(RpcUsageMode::Low, true).1, 24);
    }

    #[test]
    fn only_a_global_mandate_over_two_or_more_safes_here_feeds_a_limit() {
        let here = |s: &str| s != "elsewhere";
        let g = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(
            limit_feeding_safes(&g(&["a"]), here).is_empty(),
            "one Safe is read inline"
        );
        assert!(limit_feeding_safes(&g(&["a", "elsewhere"]), here).is_empty());
        assert_eq!(
            limit_feeding_safes(&g(&["a", "b", "elsewhere"]), here),
            ["a".to_string(), "b".to_string()].into_iter().collect()
        );
    }

    /// A reading someone asked for counts: the background does not repeat it.
    #[test]
    fn an_on_demand_reading_defers_the_background_one() {
        assert_eq!(last_read(None, None), None);
        assert_eq!(last_read(Some(10), None), Some(10));
        assert_eq!(
            last_read(None, Some(20)),
            None,
            "a new process reads once at start"
        );
        assert_eq!(last_read(Some(10), Some(20)), Some(20));
        assert_eq!(last_read(Some(30), Some(20)), Some(30));
        let now = 1_000;
        let last = last_read(Some(now - 4_000), Some(now - 30));
        let (_, by_cadence) = gates(now, None, last, 60, 60);
        assert!(!background_reading_due(now, last, by_cadence, false));
        assert!(!background_reading_due(now, last, by_cadence, true));
    }

    /// An on-demand reading's outcome is what the connection's status shows.
    #[test]
    fn an_on_demand_reading_reports_its_outcome() {
        use super::{PollStatusMap, chain_reachability, note_reading};
        let settings = crate::setup::requirements::tests_support::demo_settings(false);
        let chain = settings.machines["demo"].chain.clone();
        let statuses = PollStatusMap::default();
        note_reading(&statuses, "demo", 100, Some(true));
        assert_eq!(
            chain_reachability(&settings, &statuses.lock().unwrap(), &chain),
            Some(false)
        );
        note_reading(&statuses, "demo", 110, None);
        assert_eq!(
            chain_reachability(&settings, &statuses.lock().unwrap(), &chain),
            Some(true)
        );
        assert_eq!(
            statuses.lock().unwrap()["demo"].last_success_unix,
            Some(110)
        );
        // A failure that is not the connection never reads "Not reachable".
        note_reading(&statuses, "demo", 120, Some(false));
        assert_eq!(
            chain_reachability(&settings, &statuses.lock().unwrap(), &chain),
            Some(true)
        );
    }
}
