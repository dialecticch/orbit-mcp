//! Pipeline orchestration: build, simulate, policy, then execute or enqueue.
//!
//! Every production path to `writes::execute` goes through here, so policy cannot be bypassed.
//! No mandate means execute refuses (simulation still runs). Execute re-evaluates policy with
//! current counters and a fresh fork-backend facts sim; a sim receipt proves simulation, not permission.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use alloy::{
    network::EthereumWallet,
    primitives::{Address, U256, keccak256},
};
use serde::Serialize;

use crate::{
    chain::{
        Providers, RootProvider,
        module::{IERC20, IMakinaXModule, IOracleRegistry},
    },
    error::{Error, Result},
    governance::GovernanceStamp,
    indexer::{IndexerStore, PendingConfirmation},
    instructions::{InstructionLibrary, library::ActionKind},
    policy::{
        MandateRegistry,
        engine::{ActionFacts, Counters, PolicyResult, Verdict},
        mandate::parse_amount,
        matrix::{MatrixInput, matrix_verdict},
        sources::{SeveritySource, StalenessSource},
        what_fits,
    },
    safety::audit_log::{AuditLog, AuditOutcome},
    settings::{MachineConfig, Settings},
    simulation::TenderlyClient,
    writes::{
        BuiltCall, CallSpec, ExecTarget, ExecuteArgsCore, ExecutionResult, ForkManager, SimBackend,
        SimReceiptStore, SimulationResult, execute, simulate,
    },
};

pub mod agent_approval;
mod borrow_limit;
pub mod breaker;
pub(crate) mod core_perp;
pub mod core_transfer;
pub(crate) mod limit_refusal;
pub(crate) mod reference_unavailable;
mod signed_recipient;
use signed_recipient::{capped_but_unread, earlier_send, fixed_recipient, rows_to_recipient};

/// Everything the pipeline (and the owner endpoint) needs. Cheap to clone.
#[derive(Clone)]
pub struct PipelineCtx {
    pub settings: Settings,
    pub providers: Providers,
    pub libraries: Arc<BTreeMap<String, InstructionLibrary>>,
    pub indexer: Arc<Mutex<IndexerStore>>,
    /// The rehearsal ledger. A fork run reads and writes this store in place of `indexer`
    /// (see [`PipelineCtx::for_run`]), so practice runs never touch live budgets, cadence,
    /// breaker, reviews, NAV snapshots or ledgers. Opened on the first practice run.
    pub rehearsal: RehearsalLedger,
    pub wallet: Option<EthereumWallet>,
    pub operator: Option<Address>,
    pub receipts: Arc<SimReceiptStore>,
    pub forks: Arc<ForkManager>,
    pub audit: Arc<AuditLog>,
    pub tenderly: Option<TenderlyClient>,
    pub mandates: Arc<MandateRegistry>,
    pub staleness: Arc<dyn StalenessSource>,
    /// Curator data-feed cache (data-feed spec v1), keyed (machine, package_id).
    /// Empty when no machine has a feed (legacy `[safes.*.data_feed]` or
    /// installed feed-bearing packages).
    pub feed: crate::feed::FeedCache,
    /// Machine → position → governing packages. Rebuilt on startup, refresh and package install/remove.
    pub provenance: crate::feed::SharedProvenance,
    pub severity: Arc<dyn SeveritySource>,
    /// Serializes the nonce-fetch → send window across every caller.
    ///
    /// Process-wide rather than per-address: concurrent sends (agent action, owner-page approval,
    /// veto-window auto-executor) would otherwise read the same pending nonce.
    pub send_lock: Arc<tokio::sync::Mutex<()>>,
    /// Cross-process half of the send lock, taken only where a transaction is signed and broadcast,
    /// inside the `send_lock` window. An advisory lock on `<state>/send.lock`.
    /// Order is always `send_lock` then `send_gate`.
    pub send_gate: crate::writes::send_gate::SendGate,
    /// The pre-send hook every module send passes (`makinax::ext::Executor` is built with it in
    /// `writes::execute`). `Arc`, so every clone of this context shares one set of approvals.
    pub orbit_hook: Arc<crate::orbit_hook::OrbitHook>,
    pub quotes: Arc<crate::quotes::QuoteStore>,
    pub adapters: Vec<Arc<dyn crate::quotes::QuoteAdapter>>,
    /// SATISFIED setup checks, cached for the length of the session.
    ///
    /// `Arc`, so every clone of this context shares one cache. Misses are never stored
    /// (see `setup::cache`), and Orbit's own executions clear it.
    pub setup_cache: Arc<crate::setup::cache::VerificationCache>,
}

/// What a practice run says when its ledger cannot be opened.
pub const PRACTICE_LEDGER_UNAVAILABLE: &str = "Practice runs are unavailable right now: Orbit could \
     not open its practice ledger. Nothing was sent. Live actions are not affected.";

/// The rehearsal ledger, opened lazily by the first practice run. A file that cannot be opened
/// refuses practice runs only; the server and live actions never depend on it.
#[derive(Clone)]
pub struct RehearsalLedger {
    path: Option<std::path::PathBuf>,
    store: Arc<Mutex<Option<Arc<Mutex<IndexerStore>>>>>,
}

impl RehearsalLedger {
    /// A ledger at `path`, opened on first use.
    pub fn lazy(path: std::path::PathBuf) -> Self {
        Self {
            path: Some(path),
            store: Arc::new(Mutex::new(None)),
        }
    }

    /// The store, if a practice run has opened it.
    pub fn opened(&self) -> Option<Arc<Mutex<IndexerStore>>> {
        self.store.lock().unwrap().clone()
    }

    /// The store, opening it now if needed.
    pub fn open(&self) -> Result<Arc<Mutex<IndexerStore>>> {
        let mut slot = self.store.lock().unwrap();
        if let Some(store) = slot.as_ref() {
            return Ok(store.clone());
        }
        let opened = self
            .path
            .as_deref()
            .ok_or_else(|| Error::Config(PRACTICE_LEDGER_UNAVAILABLE.into()))
            .and_then(IndexerStore::open);
        match opened {
            Ok(store) => {
                let store = Arc::new(Mutex::new(store));
                *slot = Some(store.clone());
                Ok(store)
            }
            Err(e) => {
                tracing::warn!(error = %e, "practice ledger could not be opened; practice runs refused");
                Err(Error::Config(PRACTICE_LEDGER_UNAVAILABLE.into()))
            }
        }
    }

    /// Whether this ledger is the live store itself (a test harness).
    pub fn shares(&self, live: &Arc<Mutex<IndexerStore>>) -> bool {
        self.opened().is_some_and(|r| Arc::ptr_eq(&r, live))
    }
}

/// An already-open store (tests and harnesses; pass the live store to share it).
impl From<Arc<Mutex<IndexerStore>>> for RehearsalLedger {
    fn from(store: Arc<Mutex<IndexerStore>>) -> Self {
        Self {
            path: None,
            store: Arc::new(Mutex::new(Some(store))),
        }
    }
}

impl PipelineCtx {
    pub fn cfg<'a>(&'a self, machine: &str) -> Result<&'a MachineConfig> {
        self.settings
            .machines
            .get(machine)
            .ok_or_else(|| Error::UnknownMachine(machine.to_string()))
    }

    pub fn lib<'a>(&'a self, machine: &str) -> Result<&'a InstructionLibrary> {
        self.libraries
            .get(machine)
            .ok_or_else(|| Error::UnknownMachine(machine.to_string()))
    }

    /// The context an action runs under. Live: unchanged. Fork: every ledger read and write goes to
    /// the rehearsal store, seeded once per machine with the latest live snapshot.
    pub fn for_run(&self, run_on: crate::writes::RunOn) -> Result<PipelineCtx> {
        let mut ctx = self.clone();
        if run_on != crate::writes::RunOn::Fork {
            return Ok(ctx);
        }
        let rehearsal = self.rehearsal.open()?;
        if !Arc::ptr_eq(&self.indexer, &rehearsal) {
            rehearsal
                .lock()
                .unwrap()
                .settle_wallet_histories(&self.settings);
            seed_rehearsal(&self.indexer, &rehearsal, self.settings.machines.keys());
            ctx.indexer = rehearsal;
        }
        Ok(ctx)
    }
}

/// The rehearsal ledger's view of every Safe.
///
/// A Safe the ledger has never seen is seeded from its live reading. A copy that is still exactly
/// a live reading is refreshed when live has a newer one; a reading a practice run wrote itself
/// is never overwritten.
fn seed_rehearsal<'a>(
    live: &Arc<std::sync::Mutex<crate::indexer::IndexerStore>>,
    rehearsal: &Arc<std::sync::Mutex<crate::indexer::IndexerStore>>,
    machines: impl Iterator<Item = &'a String>,
) {
    for machine in machines {
        let Some(newest_live) = live.lock().unwrap().latest_snapshot(machine).ok().flatten() else {
            continue;
        };
        let held = rehearsal
            .lock()
            .unwrap()
            .latest_snapshot(machine)
            .ok()
            .flatten();
        let refresh = match &held {
            None => true,
            Some(h) => {
                is_rehearsal_seed(live, rehearsal, machine, h)
                    && (newest_live.block, newest_live.ts_unix) > (h.block, h.ts_unix)
            }
        };
        if refresh {
            let r = rehearsal.lock().unwrap();
            if r.insert_snapshot(&newest_live).is_ok() {
                // The seed is marked in the practice store itself, so it is recognised however the live history is thinned.
                let _ = r.set_flag(&seed_flag(machine), &seed_mark(&newest_live));
            }
        }
    }
}

pub(crate) fn seed_flag(machine: &str) -> String {
    format!("rehearsal_seed:{machine}")
}

fn seed_mark(r: &crate::indexer::SnapshotRow) -> String {
    // The reading's value too, so a practice reading at the same second and block never passes as the seed.
    format!("{}:{}:{}", r.ts_unix, r.block, r.nav)
}

/// At startup, before any thinning, marks each Safe's legacy practice seed (made before marks)
/// while its identical live reading still exists. Only when the practice ledger already exists.
pub fn mark_legacy_rehearsal_seeds(
    live: &Arc<std::sync::Mutex<crate::indexer::IndexerStore>>,
    position_index_db: &std::path::Path,
    machines: impl Iterator<Item = String>,
) {
    let Ok(path) = crate::indexer::separate_rehearsal_db_path(position_index_db) else {
        return;
    };
    if !path.exists() {
        return;
    }
    let Ok(store) = crate::indexer::IndexerStore::open(&path) else {
        return;
    };
    let rehearsal = Arc::new(std::sync::Mutex::new(store));
    for machine in machines {
        let held = rehearsal
            .lock()
            .unwrap()
            .latest_snapshot(&machine)
            .ok()
            .flatten();
        if let Some(h) = held {
            // Marks it when its live twin is there; a practice run's own reading (no twin) stays unmarked.
            let _ = is_rehearsal_seed(live, &rehearsal, &machine, &h);
        }
    }
}

/// Whether the practice store's newest reading for `machine` is still the seed copied from live.
/// Recognised by its mark in the practice store; a seed made before marks is recognised once by
/// its identical live reading. An unmarked reading with no live twin is a practice run's own.
fn is_rehearsal_seed(
    live: &Arc<std::sync::Mutex<crate::indexer::IndexerStore>>,
    rehearsal: &Arc<std::sync::Mutex<crate::indexer::IndexerStore>>,
    machine: &str,
    h: &crate::indexer::SnapshotRow,
) -> bool {
    let r = rehearsal.lock().unwrap();
    if let Ok(Some(mark)) = r.get_flag(&seed_flag(machine)) {
        return mark == seed_mark(h);
    }
    let twin = live
        .lock()
        .unwrap()
        .snapshots_between(machine, h.ts_unix, h.ts_unix)
        .ok()
        .is_some_and(|rows| {
            rows.iter().any(|x| {
                x.block == h.block && x.nav == h.nav && x.positions_json == h.positions_json
            })
        });
    if twin {
        let _ = r.set_flag(&seed_flag(machine), &seed_mark(h));
    }
    twin
}

/// Accounting-currency context for a machine (label + decimals + address).
pub async fn ccy_context(provider: &RootProvider, module: Address) -> Result<(Address, u8)> {
    ccy_context_at(provider, module, None).await
}

/// [`ccy_context`] read at block `at` (the pinned facts block), or at the latest block when `None`.
pub async fn ccy_context_at(
    provider: &RootProvider,
    module: Address,
    at: Option<u64>,
) -> Result<(Address, u8)> {
    let tag = at.map(alloy::eips::BlockId::from).unwrap_or_default();
    let m = IMakinaXModule::new(module, provider);
    let acct = m
        .accountingCurrency()
        .block(tag)
        .call()
        .await
        .map_err(|e| Error::Rpc(format!("accountingCurrency: {}", e)))?;
    if acct == Address::ZERO {
        return Ok((acct, crate::portfolio::ORACLE_REFERENCE_DECIMALS));
    }
    // The accounting currency's scale: every governed amount is denominated in it, so there is no
    // safe fallback — refuse.
    let dec = IERC20::new(acct, provider)
        .decimals()
        .block(tag)
        .call()
        .await
        .map_err(|e| {
            Error::Rpc(format!(
                "decimals() for the accounting currency {acct:?}: {e} — policy cannot evaluate \
                 amounts in a currency whose scale could not be read"
            ))
        })?;
    Ok((acct, dec))
}

/// Price a raw token amount into accounting-ccy raw units. None = unpriceable.
pub async fn price_token(
    provider: &RootProvider,
    module: Address,
    acct_ccy: Address,
    token: Address,
    amount_raw: U256,
    token_decimals: u8,
) -> Option<U256> {
    price_token_at(
        provider,
        module,
        acct_ccy,
        token,
        amount_raw,
        token_decimals,
        None,
    )
    .await
}

/// [`price_token`] read at block `at` (the pinned facts block).
pub async fn price_token_at(
    provider: &RootProvider,
    module: Address,
    acct_ccy: Address,
    token: Address,
    amount_raw: U256,
    token_decimals: u8,
    at: Option<u64>,
) -> Option<U256> {
    if token == acct_ccy {
        return Some(amount_raw);
    }
    let tag = at.map(alloy::eips::BlockId::from).unwrap_or_default();
    let oracle = IOracleRegistry::new(module, provider);
    let price = if acct_ccy == Address::ZERO {
        oracle
            .getReferencePrice(token)
            .block(tag)
            .call()
            .await
            .ok()?
    } else {
        oracle
            .getPrice(token, acct_ccy)
            .block(tag)
            .call()
            .await
            .ok()?
    };
    checked_token_value(amount_raw, price, token_decimals)
}

fn checked_token_value(amount: U256, price: U256, decimals: u8) -> Option<U256> {
    if price.is_zero() {
        return None;
    }
    let scale = U256::from(10u64).checked_pow(U256::from(decimals))?;
    amount.checked_mul(price)?.checked_div(scale)
}

/// Before policy reads any chain fact, the facts it will read at the simulation's block
/// (operating mode, accounting currency, module root, and the decimals, balances and oracle
/// prices of every token involved or held) are read on a reference connection at that same
/// block and must be identical on the configured connection. Fail closed: a difference, a
/// failed configured read, or no reference at all refuses. A practice fork whose state was
/// changed by practice runs is not the chain and is not compared.
async fn facts_reference_check(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    call: &CallSpec,
    sim: &SimulationResult,
    dev: bool,
) -> Result<(
    crate::onboard::reference_rpc::VerifiedFacts,
    Option<crate::portfolio::confirmed_nav::NavInputs>,
    // Why the facts are the configured connection's own, unconfirmed (no reference could answer).
    // Only an exit may act on them.
    Option<String>,
)> {
    let provider = ctx.providers.get(&cfg.chain)?;
    // Everything the NAV values is confirmed in this same check, so policy never divides by the stored snapshot.
    let nav = ctx.lib(machine).ok().map(|lib| {
        crate::portfolio::confirmed_nav::NavInputs::gather(
            &ctx.indexer,
            machine,
            cfg,
            lib,
            cfg.read_operator(ctx.operator),
            &ctx.settings,
        )
    });
    let mut tokens: Vec<Address> = sim
        .balance_diffs
        .iter()
        .filter_map(|d| d.token.parse().ok())
        .collect();
    match call {
        CallSpec::Swap {
            order: Some(order), ..
        } => tokens.extend(order.input_token.parse::<Address>().ok()),
        CallSpec::Bridge { order } => tokens.extend(order.input_token.parse::<Address>().ok()),
        _ => {}
    }
    if let Ok(Some(row)) = ctx.indexer.lock().unwrap().latest_snapshot(machine) {
        tokens.extend(crate::onboard::reference_rpc::tokens_from_balances_json(
            &row.balances_json,
        ));
    }
    tokens.extend(nav.iter().flat_map(|n| n.tokens()));
    tokens.sort();
    tokens.dedup();
    let probe = crate::onboard::reference_rpc::SafeProbe {
        safe: cfg.safe,
        module: cfg.module,
        tokens,
        position_values: nav.as_ref().and_then(|n| n.batch.clone()),
    };
    // Only an action requested as practice (ExecTarget::Dev, decided before the simulation) reads
    // its own fork's answers; no money moves there. A live action is always confirmed.
    let mut nav = nav;
    if dev {
        let facts =
            crate::onboard::reference_rpc::practice_facts(provider, sim.block, &probe).await;
        if let Some(n) = nav.as_mut() {
            n.confirm_in_flight(provider, cfg.safe, cfg.module, sim.block)
                .await
                .map_err(facts_refusal)?;
        }
        return Ok((facts, nav, None));
    }
    if sim.fork_state.as_deref().is_some_and(|s| s != "clean") {
        return Err(Error::PolicyDenied {
            rule: "facts.reference".into(),
            explanation: "Orbit could not confirm what it read about your Safe for this action: \
                          it was read from a practice copy that practice runs changed"
                .into(),
            remediation: Some("Nothing was done. Try again in a moment.".into()),
        });
    }
    // A facts block below a head a reference had already reported before the simulation started
    // was old already, however well it then agrees.
    crate::onboard::reference_rpc::already_old_for(&cfg.chain, &sim.sim_receipt.id, sim.block)
        .await
        .map_err(facts_refusal)?;
    let tuning = crate::onboard::reference_reads::Tuning::from_fork(&ctx.settings.fork);
    let started_at = chrono::Utc::now().timestamp();
    let checked = crate::onboard::reference_rpc::action_check(
        provider, &cfg.chain, sim.block, &probe, tuning,
    )
    .await;
    // A proven difference pauses the network, as the background check's would; an agreement of
    // every fact lifts such a pause.
    match &checked {
        Err(crate::onboard::reference_rpc::FactsRefusal::Contradicted { what, fact, .. }) => {
            record_contradiction(
                ctx,
                cfg,
                started_at,
                what,
                crate::onboard::reference_rpc::SOURCE_ACTION_FACTS,
                fact,
            )
            .await;
        }
        // Only the facts this check re-read and agreed on can lift a pause.
        Ok(facts) => {
            let mut agreed = facts.agreed_facts.clone();
            let positions_complete = nav.as_ref().is_some_and(|n| {
                n.batch.as_ref().is_none_or(|b| {
                    b.caller.is_some()
                        && facts
                            .answer(cfg.module, &b.data)
                            .is_some_and(|v| !v.is_empty())
                })
            });
            if positions_complete && !agreed.is_empty() {
                agreed.push(crate::onboard::reference_rpc::FULL_EVM_REREAD.to_string());
            }
            record_action_agreement(
                ctx,
                cfg,
                started_at,
                crate::onboard::reference_rpc::SOURCE_ACTION_FACTS,
                &agreed,
            )
            .await;
        }
        Err(_) => {}
    }
    let (facts, mut unconfirmed) = reference_unavailable::confirmed_or_unconfirmed(checked)?;
    // The simulation's operating mode was read at the latest block on the configured connection;
    // every decision that uses it must use the confirmed mode at the facts block.
    // An in-flight bridge send counts toward the NAV only once a reference confirms its source receipt.
    if let Some(n) = nav
        .as_mut()
        .filter(|n| n.in_flight.iter().flatten().next().is_some())
    {
        // When no reference confirmed the facts, or none can be asked about the receipts, they are
        // read on the configured connection (unconfirmed). A reference that answers must agree.
        let reference = if unconfirmed.is_some() {
            provider.clone()
        } else {
            match crate::onboard::reference_rpc::receipt_reference(
                provider,
                &cfg.chain,
                &n.in_flight_hashes(),
                tuning,
            )
            .await
            .map_err(facts_refusal)?
            {
                Some(reference) => reference,
                // No reference could be asked about the receipts; nothing disagreed, so they are read on the
                // connection and the facts are marked unconfirmed.
                None => {
                    unconfirmed = Some(crate::onboard::reference_rpc::no_live_source());
                    provider.clone()
                }
            }
        };
        n.confirm_in_flight(&reference, cfg.safe, cfg.module, sim.block)
            .await
            .map_err(facts_refusal)?;
    }
    reference_unavailable::mode_agrees(&facts, cfg.module, &sim.operating_mode)?;
    Ok((facts, nav, unconfirmed))
}

/// Why a HyperCore order's facts are unconfirmed (the `why` behind `facts_unconfirmed`).
const CORE_UNCONFIRMED: &str = "Orbit could not confirm what it read about your Safe for this \
     action: Orbit's own reference connections did not confirm the HyperCore reads for this order";

/// Records a contradiction an action-time check proved for this Safe as a network pause,
/// bound to its configured endpoints and module like the background check's records.
async fn record_contradiction(
    ctx: &PipelineCtx,
    cfg: &MachineConfig,
    started_at: i64,
    what: &str,
    source: &'static str,
    fact: &str,
) {
    crate::onboard::reference_rpc::record_contradiction(
        &ctx.settings.state_dir(),
        &cfg.chain,
        cfg.safe,
        &configured_binding(ctx, cfg),
        started_at,
        what,
        source,
        fact,
    )
    .await;
}

/// An action-time check of kind `source` agreed on every fact; lifts this Safe's pause of that kind, if any.
async fn record_action_agreement(
    ctx: &PipelineCtx,
    cfg: &MachineConfig,
    started_at: i64,
    source: &'static str,
    agreed: &[String],
) {
    crate::onboard::reference_rpc::record_action_agreement(
        &ctx.settings.state_dir(),
        &cfg.chain,
        cfg.safe,
        &configured_binding(ctx, cfg),
        started_at,
        source,
        agreed,
    )
    .await;
}

fn configured_binding(ctx: &PipelineCtx, cfg: &MachineConfig) -> String {
    let endpoints = ctx
        .settings
        .rpc_urls
        .get(&cfg.chain)
        .map(|e| e.list())
        .unwrap_or_default();
    crate::onboard::reference_rpc::binding(&endpoints, cfg.module)
}

/// The refusal for a fact that could not be confirmed (retryable).
fn facts_refusal(why: String) -> Error {
    Error::PolicyDenied {
        // A connection behind the network has its own rule.
        rule: crate::onboard::reference_rpc::facts_rule_for(&why).into(),
        explanation: why,
        remediation: Some(
            "Nothing was done. Try again in a moment; if it keeps happening, use a network \
             connection from a provider you trust."
                .into(),
        ),
    }
}

/// A token amount priced from the confirmed oracle answer only.
fn verified_price(
    facts: &crate::onboard::reference_rpc::VerifiedFacts,
    module: Address,
    acct_ccy: Address,
    token: Address,
    amount_raw: U256,
    token_decimals: u8,
) -> Option<U256> {
    if token == acct_ccy {
        return Some(amount_raw);
    }
    checked_token_value(
        amount_raw,
        facts.price(module, acct_ccy, token)?,
        token_decimals,
    )
}

/// Gathered, owned facts plus the pieces policy result reporting needs.
pub struct GatheredFacts {
    pub core_order_direction: Option<crate::policy::engine::Direction>,
    /// An open position on the Core order's market, read at the order's pinned block; `None` when not read.
    pub core_open_position: Option<bool>,
    /// A checked close whose position nobody could read (`core_perp::Risk::close_unread`).
    pub core_close_unread: bool,
    /// A HyperCore action is on this call (order, close or cancel).
    pub is_core_order: bool,
    /// Perp leverage inputs at the order's pinned block, or why not.
    pub perp: Option<std::result::Result<crate::policy::global_eval::PerpFacts, String>>,
    pub notional_raw: Option<U256>,
    pub swap_into_accounting: bool,
    pub is_debt_position: bool,
    pub position_id: Option<String>,
    pub nav_raw: Option<crate::portfolio::Signed>,
    pub nav_unavailable_reason: Option<&'static str>,
    /// The module's wait between actions, confirmed at the facts block (the breaker's loss window
    /// is a multiple of it). `None` when the module does not answer the read on either side.
    pub breaker_cooldown_s: Option<u64>,
    /// A perp increase's Hyperliquid account as the value limits count it, or the measured reason
    /// it could not be established. `None` off Core.
    pub core_exposure: Option<std::result::Result<core_perp::CoreExposure, core_perp::ExposureGap>>,
    pub position_value_after_raw: Option<U256>,
    /// Whether that value was measured by a real accounting step ([`accounting_measured`]). Without
    /// one the module answers 0. The borrowing limit asks; the other limits use the value as it is.
    pub accounting_measured: bool,
    pub ccy_decimals: u8,
    /// The machine's accounting currency. `Address::ZERO` = the oracle's USD reference.
    pub acct_ccy: Address,
    pub matrix: Option<crate::policy::matrix::MatrixOutcome>,
    /// Why the facts are the configured connection's own, unconfirmed (no reference connection
    /// could answer). `None`: confirmed.
    pub facts_unconfirmed: Option<String>,
}

/// Whether a real accounting instruction ran and its change was read: the one meaning of
/// "has accounting" for [`flow_unmeasured`], shared by [`gather_facts`] and the policy engine.
pub(crate) fn accounting_measured(built: &BuiltCall, sim: &SimulationResult) -> bool {
    built.has_real_accounting
        && sim
            .expected
            .as_ref()
            .is_some_and(|e| e.change.parse::<i128>().is_ok())
}

/// Whether a simulation measured balances and saw no change at all for an action that is
/// expected to move value: a harvest, swap, bridge, or position increase whose verb moves
/// tokens and has no measured accounting change to price it. An approval legitimately moves
/// nothing and is not in the list, nor are verbs only a curator manifest declares.
pub(crate) fn flow_unmeasured(
    call: &CallSpec,
    diffs: &[crate::writes::simulate::BalanceDiff],
    accounting_measured: bool,
) -> bool {
    const TOKEN_MOVING_INCREASES: &[&str] = &[
        "add_collateral",
        "deposit_vault",
        "deposit",
        "loop_in",
        "borrow",
        "supply",
        "mint",
    ];
    let moves_value = match call {
        CallSpec::Harvest { .. } | CallSpec::Swap { .. } | CallSpec::Bridge { .. } => true,
        CallSpec::ManagePosition { mgmt_action, .. } => {
            !accounting_measured
                && mgmt_action
                    .split('.')
                    .nth(1)
                    .is_some_and(|verb| TOKEN_MOVING_INCREASES.contains(&verb))
        }
        _ => false,
    };
    moves_value
        && !diffs.is_empty()
        && diffs
            .iter()
            .all(|d| d.delta.trim().parse::<i128>().is_ok_and(|v| v == 0))
}

/// The action's notional from what [`gather_facts`] measured and priced.
///
/// An action expected to move value (see [`flow_unmeasured`]) whose simulation measured balances
/// and saw every change at zero did not observe the action, so the value is unknown, never zero.
/// A backend with no flow evidence (eth_call, no diffs) is not a measurement, and neither is an approval.
pub(crate) fn compose_notional(
    call: &CallSpec,
    diffs: &[crate::writes::simulate::BalanceDiff],
    unpriceable_outflow: bool,
    outflow_value: Option<U256>,
    abs_change: Option<U256>,
    swap_value: Option<U256>,
    bridge_value: Option<U256>,
) -> Option<U256> {
    if unpriceable_outflow || flow_unmeasured(call, diffs, abs_change.is_some()) {
        return None;
    }
    match call {
        CallSpec::Swap { .. } => swap_value,
        CallSpec::Bridge { .. } => bridge_value,
        CallSpec::Raw { .. } => None, // never policy-priceable
        _ => match (outflow_value, abs_change) {
            (Some(o), Some(c)) => Some(o.max(c)),
            (Some(o), None) => Some(o),
            (None, Some(c)) => Some(c),
            (None, None) => None,
        },
    }
}

/// Notional = max(value of affected-token outflow, |position change| when a real accounting
/// instruction produced it). Swap: input amount priced. An unpriceable outflow token means notional = None.
pub async fn gather_facts(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    call: &CallSpec,
    built: &BuiltCall,
    sim: &SimulationResult,
    // The requested target, decided before the simulation.
    dev: bool,
) -> Result<GatheredFacts> {
    // The simulation's own head record lives until this step ends (the facts check and the HyperCore pin read it).
    let _kept = crate::onboard::reference_rpc::kept_guard(&sim.sim_receipt.id);
    // Every chain read below is pinned to the simulation's block, and those exact reads are first
    // compared with a reference connection at that block; any difference, or no reference, refuses.
    // The facts are decoded from the confirmed answers, never read a second time from the configured connection.
    let (facts, nav_inputs, mut facts_unconfirmed) =
        facts_reference_check(ctx, machine, cfg, call, sim, dev).await?;
    let acct_ccy = facts.accounting(cfg.module).ok_or_else(|| {
        Error::Rpc(
            "the accounting currency could not be confirmed — policy cannot evaluate amounts"
                .into(),
        )
    })?;
    let ccy_decimals = if acct_ccy == Address::ZERO {
        crate::portfolio::ORACLE_REFERENCE_DECIMALS
    } else {
        facts.decimals(acct_ccy).ok_or_else(|| {
            Error::Rpc(format!(
                "decimals() for the accounting currency {acct_ccy:?} could not be confirmed — \
                 policy cannot evaluate amounts in a currency whose scale is unknown"
            ))
        })?
    };

    // |position change| is in accounting-ccy raw units, meaningful only when a real accounting
    // instruction ran (the empty-acct sentinel returns a structural zero).
    let abs_change: Option<U256> = if built.has_real_accounting {
        sim.expected
            .as_ref()
            .and_then(|e| e.change.parse::<i128>().ok())
            .map(|c| U256::from(c.unsigned_abs()))
    } else {
        None
    };

    // Value the aggregate outflow from fork balance_diffs (negative deltas). An unpriceable
    // outflow token poisons the notional entirely: a partial sum would understate what leaves the Safe.
    let mut outflow_value: Option<U256> = None;
    let mut flow_delta_ccy: Option<i128> = None;
    let mut unpriceable_outflow = false;
    if !sim.balance_diffs.is_empty() {
        let mut total_out = U256::ZERO;
        let mut total_flow: i128 = 0;
        let mut flow_known = true;
        for d in &sim.balance_diffs {
            let Ok(token) = d.token.parse::<Address>() else {
                unpriceable_outflow = true;
                flow_known = false;
                continue;
            };
            let Ok(delta) = d.delta.parse::<i128>() else {
                unpriceable_outflow = true;
                flow_known = false;
                continue;
            };
            if delta == 0 {
                continue;
            }
            // Unreadable scale means the token is unpriceable: a guessed decimal count would mis-scale
            // the governed spend.
            let Ok(token_dec) = facts.decimals(token).ok_or("not confirmed") else {
                flow_known = false;
                if delta < 0 {
                    unpriceable_outflow = true;
                }
                continue;
            };
            let amount = U256::from(delta.unsigned_abs());
            match verified_price(&facts, cfg.module, acct_ccy, token, amount, token_dec) {
                Some(v) => {
                    if delta < 0 {
                        if let Some(sum) = total_out.checked_add(v) {
                            total_out = sum;
                        } else {
                            unpriceable_outflow = true;
                        }
                    }
                    let flow = i128::try_from(v).ok().and_then(|signed| {
                        if delta < 0 {
                            total_flow.checked_sub(signed)
                        } else {
                            total_flow.checked_add(signed)
                        }
                    });
                    if let Some(flow) = flow {
                        total_flow = flow;
                    } else {
                        flow_known = false;
                    }
                }
                None => {
                    flow_known = false;
                    if delta < 0 {
                        unpriceable_outflow = true;
                    }
                }
            }
        }
        if !unpriceable_outflow {
            outflow_value = Some(total_out);
        }
        if flow_known {
            flow_delta_ccy = Some(total_flow);
        }
    }

    // Swap input amount, priced; output-vs-accounting-ccy classification fact.
    let mut swap_into_accounting = false;
    let swap_value: Option<U256> = match call {
        CallSpec::Swap {
            order: Some(order), ..
        } => {
            if let Ok(out_token) = order.output_token.parse::<Address>() {
                swap_into_accounting = acct_ccy != Address::ZERO && out_token == acct_ccy;
            }
            let token: Address = order
                .input_token
                .parse()
                .map_err(|e| Error::InvalidParams(format!("swap input token: {}", e)))?;
            let amount: U256 = order
                .input_amount
                .parse()
                .map_err(|e| Error::InvalidParams(format!("swap input amount: {}", e)))?;
            // Unreadable scale means unpriced (None), never priced at a guess; None is treated as not satisfiable.
            match facts.decimals(token).ok_or("not confirmed") {
                Ok(token_dec) => {
                    verified_price(&facts, cfg.module, acct_ccy, token, amount, token_dec)
                }
                Err(e) => {
                    tracing::warn!(?token, error = %e, "decimals() unreadable — value left unpriced");
                    None
                }
            }
        }
        _ => None,
    };

    // A harvest's swap orders end in the accounting currency (vacuously true with none); the
    // cadence exemption for a decreasing harvest reads this as for a plain swap.
    if let CallSpec::Harvest { swap_orders, .. } = call {
        swap_into_accounting = swap_orders.iter().all(|o| {
            acct_ccy != Address::ZERO
                && o.output_token
                    .parse::<Address>()
                    .is_ok_and(|t| t == acct_ccy)
        });
    }

    // Bridge input amount, priced like a swap's input leg. Never classified as swap_into_accounting.
    let bridge_value: Option<U256> = match call {
        CallSpec::Bridge { order } => {
            let token: Address = order
                .input_token
                .parse()
                .map_err(|e| Error::InvalidParams(format!("bridge input token: {}", e)))?;
            let amount: U256 = order
                .input_amount
                .parse()
                .map_err(|e| Error::InvalidParams(format!("bridge input amount: {}", e)))?;
            // Unreadable scale means unpriced (None), never priced at a guess; None is treated as not satisfiable.
            match facts.decimals(token).ok_or("not confirmed") {
                Ok(token_dec) => {
                    verified_price(&facts, cfg.module, acct_ccy, token, amount, token_dec)
                }
                Err(e) => {
                    tracing::warn!(?token, error = %e, "decimals() unreadable — value left unpriced");
                    None
                }
            }
        }
        _ => None,
    };

    let notional_raw = compose_notional(
        call,
        &sim.balance_diffs,
        unpriceable_outflow,
        outflow_value,
        abs_change,
        swap_value,
        bridge_value,
    );

    // Position facts from the rootfile action (manage_position only).
    let (is_debt_position, position_id) = match call {
        CallSpec::ManagePosition { mgmt_action, .. } => {
            let lib = ctx.lib(machine)?;
            match lib.get(mgmt_action) {
                Ok(a) if a.kind == ActionKind::Management => (
                    a.instruction.is_debt,
                    Some(a.instruction.position_id.to_string()),
                ),
                _ => (false, None),
            }
        }
        _ => (false, None),
    };

    // NAV is recomputed at the facts block from the confirmed answers (`confirmed_nav`), never
    // taken from the stored snapshot. It is signed: the engine decides what a non-positive NAV means.
    // Post-action position value = sim expected.value.
    let nav_raw = nav_inputs
        .as_ref()
        .and_then(|n| crate::portfolio::confirmed_nav::nav_at(&facts, cfg.module, cfg.safe, n));
    let snapshot_block = Some(facts.block);
    let position_value_after_raw = sim
        .expected
        .as_ref()
        .and_then(|e| e.value.parse::<U256>().ok());

    // Mirror of the walled matrix with the machine's real guardrails.
    let matrix = if sim.operating_mode == "WALLED" {
        match (
            flow_delta_ccy,
            sim.expected
                .as_ref()
                .and_then(|e| e.change.parse::<i128>().ok()),
        ) {
            (Some(flow), Some(change)) => {
                let inc = facts.loss_bound_bps(cfg.module, true);
                let dec = facts.loss_bound_bps(cfg.module, false);
                match (inc, dec) {
                    (Some(i), Some(dl)) => Some(matrix_verdict(&MatrixInput {
                        is_debt: is_debt_position,
                        flow_delta: flow,
                        position_change: change,
                        max_increase_loss_bps: u64::try_from(i).unwrap_or(u64::MAX),
                        max_decrease_loss_bps: u64::try_from(dl).unwrap_or(u64::MAX),
                    })),
                    _ => None,
                }
            }
            _ => None,
        }
    } else {
        None
    };

    let core_started_at = chrono::Utc::now().timestamp();
    let (core, core_noted) =
        core_perp::gather(ctx, machine, cfg, call, built, sim, acct_ccy, dev).await;
    // A difference a reference proved pauses the network; a live Core read set with every read
    // confirmed lifts such a pause. Only the reads this gather re-read and agreed on can lift one.
    if let Some((what, fact)) = &core_noted.contradiction {
        record_contradiction(
            ctx,
            cfg,
            core_started_at,
            what,
            crate::onboard::reference_rpc::SOURCE_ACTION_CORE,
            fact,
        )
        .await;
    } else if !dev && !core_noted.agreed.is_empty() {
        // Exactly the reads this gather re-read and agreed on; no HyperCore gather reads every market,
        // so none emits the closed marker.
        record_action_agreement(
            ctx,
            cfg,
            core_started_at,
            crate::onboard::reference_rpc::SOURCE_ACTION_CORE,
            &core_noted.agreed,
        )
        .await;
    }
    let core = core?;
    // A HyperCore order whose reads no reference confirmed is marked like unconfirmed facts: same field, same words.
    if core_noted.unconfirmed && facts_unconfirmed.is_none() {
        facts_unconfirmed = Some(CORE_UNCONFIRMED.to_string());
    }
    // A HyperCore class transfer moves the Safe's own USDC between its own spot and perp accounts:
    // same asset, same owner, 1:1, no venue and no counterparty. It changes no exposure, so it is
    // neutral in both directions. Read from the CoreWriter payload itself, which outranks any verb
    // table or manifest guess. Only action 7; a withdraw to HyperEVM (action 13) moves funds out
    // of Core and keeps its direction.
    let core_order_direction =
        core.as_ref()
            .and_then(|risk| risk.direction)
            .or(
                core_transfer::is_internal_transfer(sim.core_writer.as_ref(), cfg.safe)
                    .then_some(crate::policy::engine::Direction::Neutral),
            );
    let core_open_position = core.as_ref().and_then(|risk| risk.open_position);
    let core_close_unread = core.as_ref().is_some_and(|risk| risk.close_unread);
    let is_core_order = core.is_some();
    let perp = core.as_ref().and_then(|risk| risk.leverage.clone());
    // A perp increase counts the Hyperliquid account (read at the order's pinned block) into this
    // Safe's value, and its posted margin as the position. Anything that cannot be established
    // (or a transfer still settling) leaves the value unknown, and the limits that divide by it refuse.
    let (
        notional_raw,
        position_id,
        position_value_after_raw,
        nav_raw,
        nav_unavailable_reason,
        core_exposure,
    ) = if let Some(core) = core {
        let notional = core.combined_notional(notional_raw, unpriceable_outflow);
        // Read the ledger only for an order that carries an account read, filling in receipt blocks a reconciled row lacks.
        let rows = if matches!(core.exposure, Some(Ok(_))) {
            let read = ctx
                .indexer
                .lock()
                .unwrap()
                .executions(Some(machine), i64::MIN, u32::MAX);
            // The block a receipt landed in is persisted to the ledger and decides Core exposure counting,
            // so it is read on a reference connection; with none, nothing is backfilled.
            let reference = crate::onboard::reference_rpc::reference_provider(&cfg.chain).await;
            let reference = &reference;
            match read {
                Ok(rows) => Ok(core_perp::fill_receipt_blocks(
                    rows,
                    |hash| async move {
                        let hash = hash.parse::<alloy::primitives::B256>().ok()?;
                        let reference = reference.as_ref()?;
                        alloy::providers::Provider::get_transaction_receipt(reference, hash)
                            .await
                            .ok()
                            .flatten()?
                            .block_number
                    },
                    |key, block| {
                        let _ = ctx.indexer.lock().unwrap().set_execution_block(key, block);
                    },
                )
                .await),
                Err(e) => Err(e),
            }
        } else {
            Ok(vec![])
        };
        let counted = core_perp::count_into_safe(
            core.exposure.clone(),
            || rows,
            snapshot_block,
            nav_raw,
            core.gross_after,
        );
        (
            notional,
            Some(core.position_id),
            counted.position_after,
            counted.nav,
            counted.reason,
            counted.exposure,
        )
    } else {
        (
            notional_raw,
            position_id,
            position_value_after_raw,
            nav_raw,
            None,
            None,
        )
    };
    Ok(GatheredFacts {
        breaker_cooldown_s: facts.cooldown_s(cfg.module),
        core_order_direction,
        core_open_position,
        core_close_unread,
        is_core_order,
        perp,
        nav_unavailable_reason,
        core_exposure,
        notional_raw,
        swap_into_accounting,
        is_debt_position,
        position_id,
        nav_raw,
        position_value_after_raw,
        accounting_measured: accounting_measured(built, sim),
        ccy_decimals,
        acct_ccy,
        matrix,
        facts_unconfirmed,
    })
}

/// Whether this call's verb is declared as an `async_actions` request by its position's
/// installed package. Such a verb starts an exit (`ActionFacts.starts_exit`). Package data only.
///
/// Scoped like [`manifest_direction`]: only a package that governs this position, and whose
/// `async_actions` passes `async_actions::validate`, counts. An unread declaration is not an
/// exit, so every gate stays in force.
pub fn starts_declared_exit(ctx: &PipelineCtx, machine: &str, call: &CallSpec) -> bool {
    let declared_request = governed_declaration(ctx, machine, call, |d, verb, _, _| {
        crate::packages::async_actions::pair_for_request(d.actions, d.instruction_key, verb)
            .is_some()
    });
    declared_request == Some(true)
}

/// `Some(open)` when this call's verb is the declared `collect` of the position's governing,
/// validate-passing package; `open` says whether a pending request record exists for that
/// position and collect verb. `None` for every other call. An unreadable record store reads as "no open record".
pub fn declared_collect_record(ctx: &PipelineCtx, machine: &str, call: &CallSpec) -> Option<bool> {
    let (position_id, verb) =
        governed_declaration(ctx, machine, call, |d, verb, position_id, _| {
            crate::packages::async_actions::pair_for_collect(d.actions, d.instruction_key, verb)
                .map(|_| (position_id.to_string(), verb.to_string()))
        })??;
    let open = crate::pending_collect::PendingCollectStore::under(&ctx.settings.state_dir())
        .list(machine)
        .map(|records| {
            records
                .iter()
                .any(|r| r.position_id == position_id && r.collect_verb == verb)
        })
        .unwrap_or(false);
    Some(open)
}

/// The call → declaration lookup the pipeline's gates share ([`starts_declared_exit`],
/// [`exit_receipt_warning`], `pending_collect::probe::note_execution`): the `async_actions`
/// declaration for this call's position from its governing, validate-passing package, handed to
/// `f` with the call's verb, the position's id and the position's governors. `None` for anything
/// that is not a ManagePosition on a governed, declared position.
pub(crate) fn governed_declaration<R>(
    ctx: &PipelineCtx,
    machine: &str,
    call: &CallSpec,
    f: impl FnOnce(
        crate::packages::async_actions::PositionDeclaration<'_>,
        &str,
        &str,
        &[crate::packages::provenance::PackageRef],
    ) -> R,
) -> Option<R> {
    let CallSpec::ManagePosition { mgmt_action, .. } = call else {
        return None;
    };
    let cfg = ctx.cfg(machine).ok()?;
    let lib = ctx.lib(machine).ok()?;
    let action = lib.get(mgmt_action).ok()?;
    let chain_id = crate::chain::chain_id_for(&cfg.chain)?;
    let position_id = action.instruction.position_id.to_string();
    let installed = crate::packages::registry::PackageRegistry::new(ctx.settings.registry_dir())
        .list(machine)
        .unwrap_or_default();
    governed_position_declaration(ctx, machine, chain_id, &installed, &position_id, |d, g| {
        f(d, &action.action, &position_id, g)
    })
}

/// The position half of [`governed_declaration`]: the same governed, validate-passing scan,
/// keyed by a position instead of a call. `installed` is the machine's installed packages.
pub(crate) fn governed_position_declaration<R>(
    ctx: &PipelineCtx,
    machine: &str,
    chain_id: u64,
    installed: &[crate::packages::registry::InstalledPackage],
    position_id: &str,
    f: impl FnOnce(
        crate::packages::async_actions::PositionDeclaration<'_>,
        &[crate::packages::provenance::PackageRef],
    ) -> R,
) -> Option<R> {
    let governors: Vec<crate::packages::provenance::PackageRef> = {
        let guard = ctx.provenance.read().ok()?;
        guard.get(machine)?.governors_of(position_id).to_vec()
    };
    if governors.is_empty() {
        return None;
    }
    let d = crate::packages::async_actions::governing_declaration(
        installed,
        &governors,
        chain_id,
        position_id,
    )?;
    Some(f(d, &governors))
}

/// Resolve the curator feed into the engine's binding inputs.
///
/// A feed's `"USD"` amounts are only comparable to our position values when the machine accounts
/// in the oracle's USD reference; any mismatch is treated as no data (gate passes, warning emitted).
/// The action's risk direction as declared by a curator-signed manifest.
///
/// - **ManagePosition**: the position's governing packages, keyed by the action verb. `None` for
///   ungoverned positions, undeclared verbs, or curator disagreement; the classifier then falls
///   back to the built-in verb table and effect inference.
/// - **Harvest**: machine-level, every installed package on the machine's chain, keyed by the
///   action verb. `None` means the manifest is silent and the harvest is neutral, unless the verb
///   is listed as an egress, which [`harvest_egress_undeclared`] catches.
pub fn manifest_direction(
    ctx: &PipelineCtx,
    machine: &str,
    position_id: Option<&str>,
    call: &CallSpec,
) -> Option<crate::instructions::direction::Direction> {
    if let CallSpec::Harvest { action, .. } = call {
        // An owner-composed leaf: Orbit is the producer; the manifest path is never consulted for it.
        if let Some(leaf) = owner_leaf_for(ctx, machine, call) {
            return match owner_leaf_direction(&leaf, action) {
                HarvestDirection::Declared(d) => Some(d),
                _ => None,
            };
        }
        let guard = ctx.provenance.read().ok()?;
        let packages = &guard.get(machine)?.packages;
        return match harvest_direction(packages, action) {
            HarvestDirection::Declared(d) => Some(d),
            // Silent, or an ordinary verb the packages disagree on (discard and fall through; the
            // harvest fallback is neutral). An egress verb in those states is a refusal, produced by
            // `harvest_refusal`, never a direction.
            HarvestDirection::Silent | HarvestDirection::Refuse(_) => None,
        };
    }
    let CallSpec::ManagePosition { mgmt_action, .. } = call else {
        return None;
    };
    let pid = position_id?;
    let guard = ctx.provenance.read().ok()?;
    let governors = guard.get(machine)?.governors_of(pid);
    if governors.is_empty() {
        return None;
    }
    let resolved = crate::packages::provenance::manifest_direction_for(governors, mgmt_action);
    if resolved.is_none()
        && crate::instructions::direction::declared_direction(mgmt_action).is_some()
    {
        // A governed position whose direction is about to come from the compiled-in table: the
        // manifest should declare it.
        tracing::warn!(
            instruction = %mgmt_action,
            packages = ?governors.iter().map(|g| g.package_id.as_str()).collect::<Vec<_>>(),
            "risk direction will come from the built-in verb table, not the governing package's manifest — declare `directions` in the manifest (the built-in fallback will be removed)"
        );
    }
    resolved
}

/// What the installed manifests say about a harvest call's direction: the three-way answer
/// the policy needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarvestDirection {
    /// Every package that declares the verb agrees.
    Declared(crate::instructions::direction::Direction),
    /// No declaration and no egress listing (a reward claim); the classifier treats it as neutral.
    /// Also an ordinary (non-egress) verb the packages disagree on.
    Silent,
    /// The verb is listed as an egress by an installed package, and either nobody declares its
    /// direction or installed packages disagree. Never a direction.
    Refuse(crate::policy::engine::HarvestRefusal),
}

/// Pure: the machine-level claim for a harvest verb, with the egress rule.
pub fn harvest_direction(
    packages: &[crate::packages::provenance::PackageRef],
    action: &str,
) -> HarvestDirection {
    use crate::packages::provenance::{DirectionClaim, egress_listed_by, manifest_direction_claim};
    let egress_by = egress_listed_by(packages, action);
    let verb = action.split('.').nth(1).unwrap_or(action);
    match (manifest_direction_claim(packages, action), egress_by) {
        (DirectionClaim::Declared(d), None) => HarvestDirection::Declared(d),
        // An egress may declare exactly one direction: `increase`. A declared `neutral` is an ungated
        // egress by another name, and a declared `decrease` lands on the loosely-gated exit arm.
        (
            DirectionClaim::Declared(crate::instructions::direction::Direction::Increase),
            Some(_),
        ) => HarvestDirection::Declared(crate::instructions::direction::Direction::Increase),
        (DirectionClaim::Declared(d), Some(pkg)) => {
            HarvestDirection::Refuse(crate::policy::engine::HarvestRefusal {
                rule: "direction.egress_not_increase",
                message: format!(
                    "an egress may only be declared `increase`: `{pkg}` lists `{verb}` under \
                     `egress` (value leaves the Safe) but the installed manifests declare it \
                     {d:?} — a {d:?} egress would run on the wrong arm ({}), so it is refused",
                    match d {
                        crate::instructions::direction::Direction::Neutral => "no cap, no review",
                        crate::instructions::direction::Direction::Decrease =>
                            "the exit arm, which caps skip by design",
                        crate::instructions::direction::Direction::Increase =>
                            unreachable!("matched above"),
                    }
                ),
            })
        }
        (DirectionClaim::Silent, None) => HarvestDirection::Silent,
        (DirectionClaim::Silent, Some(pkg)) => {
            HarvestDirection::Refuse(crate::policy::engine::HarvestRefusal {
                rule: "direction.undeclared_egress",
                message: format!(
                    "no direction declared for an egress: `{pkg}` lists `{verb}` under `egress` \
                     (value leaves the Safe) but no installed manifest declares its direction — a \
                     harvest with no direction would run ungated, so it is refused"
                ),
            })
        }
        (
            DirectionClaim::Conflict {
                a,
                a_says,
                b,
                b_says,
            },
            Some(pkg),
        ) => HarvestDirection::Refuse(crate::policy::engine::HarvestRefusal {
            rule: "direction.conflicting_egress",
            message: format!(
                "installed packages DISAGREE on the direction of `{verb}`, which `{pkg}` lists \
                     under `egress`: `{a}` declares {a_says:?}, `{b}` declares {b_says:?} — for an \
                     egress no side is picked and nothing is inferred, so it is refused"
            ),
        }),
        (DirectionClaim::Conflict { a, b, .. }, None) => {
            tracing::warn!(
                instruction = action,
                a = %a,
                b = %b,
                "installed packages DISAGREE on this harvest verb's risk direction — declaration ignored (not an egress verb), harvest stays neutral"
            );
            HarvestDirection::Silent
        }
    }
}

/// The direction of an owner-composed leaf. Orbit is the producer of this fact (no manifest
/// can speak for it): an owner target is an egress by construction, `increase`, and a leaf
/// whose verb is outside Orbit's own closed egress set is refused, never neutral.
pub fn owner_leaf_direction(
    leaf: &crate::packages::provenance::OwnerLeaf,
    action: &str,
) -> HarvestDirection {
    let verb = action.split('.').nth(1).unwrap_or(action);
    if crate::owner_targets::is_kit_egress_verb(verb) {
        HarvestDirection::Declared(crate::instructions::direction::Direction::Increase)
    } else {
        HarvestDirection::Refuse(crate::policy::engine::HarvestRefusal {
            rule: "direction.owner_leaf_not_egress",
            message: format!(
                "an owner-composed leaf may only be an egress verb: `{verb}` under `owner:{}` \
                 (recipient {}) is not one of {:?} — refused, never neutral",
                leaf.label,
                leaf.recipient.to_checksum(None),
                crate::owner_targets::KIT_EGRESS_VERBS
            ),
        })
    }
}

/// The owner leaf behind a Harvest call, if the caliber says the leaf is owner-composed: the
/// action's own position id, looked up in `MachineProvenance.owner_leaves`.
pub fn owner_leaf_for(
    ctx: &PipelineCtx,
    machine: &str,
    call: &CallSpec,
) -> Option<crate::packages::provenance::OwnerLeaf> {
    let CallSpec::Harvest { action, .. } = call else {
        return None;
    };
    let lib = ctx.lib(machine).ok()?;
    let pid = lib.get(action).ok()?.instruction.position_id.to_string();
    let guard = ctx.provenance.read().ok()?;
    guard.get(machine)?.owner_leaves.get(&pid).cloned()
}

/// A fixed native-transfer leaf whose recipient is the HyperCore deposit address on HyperEVM
/// credits Orbit's forwarder, never the Safe's Core account; every other HyperCore system
/// address is refused the same way. Refused before any gate, at execution and simulation.
fn core_credit_refusal(
    ctx: &PipelineCtx,
    machine: &str,
    action: &str,
) -> Option<crate::policy::engine::HarvestRefusal> {
    let chain = &ctx.settings.machines.get(machine)?.chain;
    let leaf = ctx.lib(machine).ok()?.get(action).ok()?;
    core_credit_refusal_for(chain, leaf)
}

/// Pure half of [`core_credit_refusal`]: the leaf's committed recipient decides.
pub fn core_credit_refusal_for(
    chain: &str,
    leaf: &crate::instructions::Action,
) -> Option<crate::policy::engine::HarvestRefusal> {
    let transfer = crate::instructions::operational::decode_fixed(leaf).ok()?;
    crate::gas_top_up::core_system_recipient(chain, transfer.recipient).then(|| {
        crate::policy::engine::HarvestRefusal {
            rule: crate::gas_top_up::CORE_CREDIT_VIA_FORWARDER,
            message: crate::gas_top_up::core_system_notice(&format!("{:#x}", transfer.recipient))
                .to_owned(),
        }
    })
}

/// A Gas Top Up with a minimum interval that the Safe would refuse right now is neither
/// simulated nor sent: the answer says when the next one is possible. Read from the leaf
/// (its store, key and interval) and the chain (the last send, the latest block's time).
/// A read that fails refuses nothing here: the simulation, which runs the leaf's own
/// check, is then the judge.
pub const GAS_TOP_UP_TOO_EARLY: &str = "gas_top_up_too_early";
async fn refuse_top_up_too_early(ctx: &PipelineCtx, machine: &str, call: &CallSpec) -> Result<()> {
    let CallSpec::Harvest { action, .. } = call else {
        return Ok(());
    };
    let (Ok(cfg), Ok(lib)) = (ctx.cfg(machine), ctx.lib(machine)) else {
        return Ok(());
    };
    let Some(cooldown) = lib
        .get(action)
        .ok()
        .and_then(|leaf| crate::instructions::operational::decode_fixed(leaf).ok())
        .and_then(|t| t.cooldown)
    else {
        return Ok(());
    };
    let Ok(provider) = ctx.providers.get(&cfg.chain) else {
        return Ok(());
    };
    let read = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        crate::gas_top_up::cooldown_status(provider, cfg.safe, &cooldown),
    )
    .await;
    match read {
        Ok(Ok(status)) => match status.too_early_notice() {
            Some(message) => Err(Error::InputRefused {
                code: GAS_TOP_UP_TOO_EARLY,
                message,
            }),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}

/// The refusal half of [`harvest_direction`], for [`ActionFacts::harvest_refusal`].
/// `None` for every non-Harvest call and for every harvest the manifests classify or leave alone.
pub fn harvest_refusal(
    ctx: &PipelineCtx,
    machine: &str,
    call: &CallSpec,
) -> Option<crate::policy::engine::HarvestRefusal> {
    let CallSpec::Harvest { action, .. } = call else {
        return None;
    };
    if let Some(refusal) = core_credit_refusal(ctx, machine, action) {
        return Some(refusal);
    }
    if let Some(leaf) = owner_leaf_for(ctx, machine, call) {
        return match owner_leaf_direction(&leaf, action) {
            HarvestDirection::Refuse(r) => Some(r),
            _ => None,
        };
    }
    let guard = ctx.provenance.read().ok()?;
    let prov = guard.get(machine)?;
    // Package records that cannot be read hold every package harvest.
    if let Some(r) = crate::packages::retired::unreadable_refusal(prov) {
        return Some(r);
    }
    match harvest_direction(&prov.packages, action) {
        HarvestDirection::Refuse(r) => Some(r),
        HarvestDirection::Silent if prov.owner_leaves_unknown => unrecorded_transfer(action),
        _ => None,
    }
}

/// With no record of the loaded root, a transfer verb Orbit composes for owner targets may be one:
/// its recipient and cap are not known, so it is refused.
fn unrecorded_transfer(action: &str) -> Option<crate::policy::engine::HarvestRefusal> {
    let verb = action.split('.').nth(1).unwrap_or(action);
    crate::owner_targets::is_kit_egress_verb(verb).then(|| crate::policy::engine::HarvestRefusal {
        rule: "direction.transfer_unrecorded",
        message: format!(
            "Orbit has no record on this computer of the permissions this Safe uses now, so it can't \
             tell which limit applies to `{verb}`. Nothing was sent. Prepare a permissions update \
             with compose_root and have the owner sign it; Orbit then has the record and this \
             transfer is checked against its own limit"
        ),
    })
}

/// [`crate::feed::PositionFeed::exit_notes`] of the packages that govern the position, each once.
fn exit_notes(
    ctx: &PipelineCtx,
    machine: &str,
    position_id: Option<&str>,
    is_increase: bool,
    starts_exit: bool,
) -> Vec<String> {
    let mut notes: Vec<String> = Vec::new();
    for p in position_id
        .map(|pid| governing_positions(ctx, machine, pid))
        .unwrap_or_default()
    {
        for note in p.exit_notes(is_increase, starts_exit) {
            if !notes.contains(&note) {
                notes.push(note);
            }
        }
    }
    notes
}

/// A governing curator says that a request on this position pays the lower of two values.
pub(crate) fn pays_the_lower_value(ctx: &PipelineCtx, machine: &str, position_id: &str) -> bool {
    governing_positions(ctx, machine, position_id)
        .iter()
        .filter_map(|p| p.exit_queue.as_ref())
        .any(|q| q.pays_the_lower_value == Some(true))
}

/// The position's data from the feeds of the packages that govern it. A package that only mentions
/// the position never speaks for it.
fn governing_positions(
    ctx: &PipelineCtx,
    machine: &str,
    position_id: &str,
) -> Vec<crate::feed::PositionFeed> {
    let feed_packages = match ctx
        .provenance
        .read()
        .unwrap()
        .get(machine)
        .map(|prov| prov.scope(Some(position_id)))
    {
        Some(crate::packages::provenance::FeedScope::Governed { feed_packages }) => feed_packages,
        _ => return Vec::new(),
    };
    feed_packages
        .iter()
        .filter_map(|pkg| {
            ctx.feed
                .get(machine, pkg)?
                .positions
                .get(position_id)
                .cloned()
        })
        .collect()
}

pub fn feed_facts(
    ctx: &PipelineCtx,
    machine: &str,
    position_id: Option<&str>,
    acct_ccy: Address,
    ccy_decimals: u8,
) -> Option<crate::policy::engine::FeedFacts> {
    let pid = position_id?;
    // Only the governing packages' feeds speak for this position. With several governors the merge
    // is most-conservative-wins: any deposit-closed wins, the smallest exit capacity binds, any
    // self-issued flag sticks, and absence from every governing feed that has fetched is `missing`.
    // A package that declares no curator data for the position (`by_design`) still speaks through a
    // row it does serve; its silence about the position is never `missing`.
    let (feed_packages, by_design) = {
        let guard = ctx.provenance.read().unwrap();
        let prov = guard.get(machine)?;
        match prov.scope(Some(pid)) {
            crate::packages::provenance::FeedScope::Governed { feed_packages } => {
                let by_design: Vec<String> = feed_packages
                    .iter()
                    .filter(|pkg| prov.declares_no_market_data(pid, pkg))
                    .cloned()
                    .collect();
                (feed_packages, by_design)
            }
            // Content-only governance / ungoverned: no curator feed speaks for this position.
            _ => return None,
        }
    };

    let usd_reference = acct_ccy == Address::ZERO;
    let mut merged: Option<crate::policy::engine::FeedFacts> = None;
    let mut any_fetched_and_absent = false;
    for pkg in &feed_packages {
        let Some(feed) = ctx.feed.get(machine, pkg) else {
            continue;
        };
        let Some(p) = feed.positions.get(pid) else {
            if feed.last_success_unix.is_some() && !by_design.contains(pkg) {
                any_fetched_and_absent = true;
            }
            continue;
        };
        let exit_capacity_raw = p.liquidity.as_ref().and_then(|l| {
            let amount = l.exit_capacity_24h.as_ref()?;
            let is_usd = l
                .currency
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case("USD"));
            if !(usd_reference && is_usd) {
                return None; // currency absent or mismatched ⇒ no data, not zero
            }
            parse_amount(amount, ccy_decimals).ok()
        });
        let facts = crate::policy::engine::FeedFacts {
            deposit_open: p.capacity.as_ref().and_then(|c| c.deposit_open),
            exit_capacity_raw,
            self_issued: p.self_issued,
            missing: false,
        };
        merged = Some(match merged.take() {
            None => facts,
            Some(prev) => crate::policy::engine::FeedFacts {
                // Any governing curator saying "closed" wins.
                deposit_open: match (prev.deposit_open, facts.deposit_open) {
                    (Some(a), Some(b)) => Some(a && b),
                    (a, b) => a.or(b),
                },
                // The most restrictive exit-capacity estimate binds.
                exit_capacity_raw: match (prev.exit_capacity_raw, facts.exit_capacity_raw) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                },
                self_issued: prev.self_issued || facts.self_issued,
                missing: false,
            },
        });
    }
    match merged {
        Some(m) => Some(m),
        // In the rootfile, absent from every governing feed that has fetched.
        None if any_fetched_and_absent => Some(crate::policy::engine::FeedFacts {
            missing: true,
            ..Default::default()
        }),
        // Governing feeds exist but none has ever fetched: staleness handles that; there are no facts to gate on.
        None => None,
    }
}

/// One governed Safe's contribution to the fleet 24h deployment total.
///
/// The accounting scale persisted with the Safe's snapshot converts its raw spend to the global
/// basis. No snapshot, or one without `nav_decimals`, means the scale is unknown and the Safe
/// poisons the total (the cap fails closed on increases). The exception: a Safe whose ledger
/// shows no spend in the window contributes zero at every scale.
fn g1_contributor(
    safe: &str,
    spent_24h_raw: U256,
    scale: Option<u8>,
) -> std::result::Result<crate::policy::g1_runtime::SafeSpend, String> {
    match scale {
        Some(decimals) => Ok(crate::policy::g1_runtime::SafeSpend {
            safe: safe.to_string(),
            spent_24h_raw,
            decimals,
        }),
        None if spent_24h_raw.is_zero() => Ok(crate::policy::g1_runtime::SafeSpend {
            safe: safe.to_string(),
            spent_24h_raw: U256::ZERO,
            decimals: 0,
        }),
        None => Err(format!(
            "{safe}: no accounting scale recorded with its latest snapshot, so its 24h spend \
             cannot be converted to the global basis"
        )),
    }
}

/// Why the fleet 24 h aggregate is incomplete. A Safe removed from config while the signed
/// limits still name it is reported as such, not as a missing accounting scale.
fn spend_incomplete_reason(unscalable: &[String]) -> String {
    let removed = crate::policy::g1_runtime::REMOVED_SAFE_STILL_SIGNED;
    let others: Vec<&str> = unscalable
        .iter()
        .map(String::as_str)
        .filter(|u| *u != removed)
        .collect();
    let dropped = (!others.is_empty()).then(|| {
        format!(
            "governed safe(s) with no recorded accounting scale were dropped from the fleet 24h \
             aggregate: {}",
            others.join(", ")
        )
    });
    if others.len() == unscalable.len() {
        return dropped.unwrap_or_default();
    }
    // The engine appends its own full stop after the reason.
    let plain = removed.trim_end_matches('.');
    match dropped {
        Some(d) => format!("{plain}; also {d}"),
        None => plain.to_string(),
    }
}

/// The global deployment reading for the 24 h before `now`, for a fleet on G1.
///
/// A view over the per-safe ledgers, which remain the source of truth. Internal bridges between
/// governed safes are excluded: moving capital between our own safes deploys nothing.
fn global_counters_at(
    ctx: &PipelineCtx,
    g1: &crate::policy::global::GlobalMandate,
    now: i64,
    reads: &DayReads<'_>,
) -> Result<crate::policy::g1_runtime::GlobalSpend> {
    use std::collections::BTreeMap;

    // M5: where an internal bridge may land: each governed Safe's own address on its network.
    let governed_safes: std::collections::BTreeSet<(u64, alloy::primitives::Address)> = g1
        .mandate
        .safes
        .iter()
        .filter_map(|s| ctx.settings.machines.get(s))
        .filter_map(|m| crate::chain::chain_id_for(&m.chain).map(|id| (id, m.safe)))
        .collect();

    let mut per_safe = Vec::new();
    // Safes whose spend could not be lifted to the global basis. Carried out rather than dropped:
    // a silently smaller global spend is a cap that stopped binding.
    let mut unscalable: Vec<String> = Vec::new();
    let mut internal: BTreeMap<String, (U256, Vec<String>)> = BTreeMap::new();
    for safe in &g1.mandate.safes {
        // A governed Safe this Orbit no longer has in config (removed while the signed limits still
        // name it) is not skipped: the ledger keeps its rows under the signed name, so its spend is
        // read like a configured Safe's. Only when that read fails, or the spend can't be put on a
        // known scale, is the aggregate incomplete (`REMOVED_SAFE_STILL_SIGNED`).
        let removed = !ctx.settings.machines.contains_key(safe);
        let removed_unreadable =
            || crate::policy::g1_runtime::REMOVED_SAFE_STILL_SIGNED.to_string();
        let rows = match reads.spends_since(safe, now - 86_400) {
            Ok(rows) => rows,
            Err(e) if removed => {
                tracing::warn!(safe, error = %e, "G1 spend for a removed safe is unreadable");
                unscalable.push(removed_unreadable());
                continue;
            }
            Err(e) => return Err(e),
        };
        let (spent, corrupt) = net_spend_window(
            &rows,
            |ref_id| reads.charge_ts(safe, ref_id).ok().flatten(),
            now - 86_400,
        );
        if removed && !corrupt.is_empty() {
            tracing::warn!(safe, corrupt = ?corrupt, "G1 spend for a removed safe is unreadable");
            unscalable.push(removed_unreadable());
            continue;
        }
        if !corrupt.is_empty() {
            // A ledger this aggregate cannot fully read poisons it like a missing accounting scale does:
            // a partial reading never binds the global cap.
            unscalable.push(format!("{safe}: {}", corrupt.join("; ")));
            continue;
        }
        // Bridge sends whose destination is a safe this document governs are internal transfers,
        // matched on chain id exactly as the stage-1 double-count check does. What is left out is
        // that send's own charge in this window (its `policy_spend` row, joined by op id = ref_id,
        // net of its own releases), already in this Safe's accounting units; never the bridged
        // token amount, whose units differ. It stays left out once the send has arrived.
        let (internal_raw, ops) = internal_bridge_charges(
            &rows,
            |ref_id| reads.operation(ref_id),
            ctx.settings.machines.get(safe).map(|m| m.safe),
            &governed_safes,
        );
        if !internal_raw.is_zero() {
            internal.insert(safe.clone(), (internal_raw, ops));
        }
        // The accounting decimals persisted with the snapshot, so the spend converts at the same scale
        // the NAV was rendered at.
        //
        // No snapshot, or one predating `nav_decimals`, means the scale is unknown, and a guessed 18
        // against a 6-dp safe would understate its spend by 10^12. Omitting the safe would understate
        // the aggregate too, so the aggregate is poisoned instead (`aggregate_spend` treats a missing
        // contributor correctly).
        let scale = reads.scale(safe);
        match g1_contributor(safe, spent, scale) {
            Ok(row) => per_safe.push(row),
            Err(_) if removed => unscalable.push(removed_unreadable()),
            Err(why) => {
                tracing::warn!(
                    safe,
                    "G1 spend for this safe is UNSCALABLE: no accounting scale recorded, and \
                     converting at a guessed 18 dp would understate a 6-dp safe's spend by 10^12"
                );
                unscalable.push(why);
            }
        }
    }
    // A Safe signed before it was created, and not created yet (set aside by the canonical view),
    // contributes zero and never reads as a removed Safe. Should its ledger hold spend after all,
    // or be unreadable, the aggregate is incomplete (fail closed).
    if let Some(scope) = &g1.overlay_scope {
        for safe in scope.pending.keys() {
            match reads.spends_since(safe, now - 86_400) {
                Ok(rows) if rows.is_empty() => {}
                Ok(_) => unscalable
                    .push(crate::policy::g1_runtime::REMOVED_SAFE_STILL_SIGNED.to_string()),
                Err(e) => {
                    tracing::warn!(safe, error = %e, "G1 spend for a Safe not created yet is unreadable");
                    unscalable.push(format!("{safe}: its 24h spend couldn't be read"));
                }
            }
        }
    }
    Ok(crate::policy::g1_runtime::aggregate_spend(
        &per_safe, &internal, unscalable,
    ))
}

/// What the signed limits' Safes spent in the 24 h before `now`, in `decimals`, and why that total is
/// not complete, if it isn't. The check of an action and every display of what is left read it here.
fn fleet_day(
    ctx: &PipelineCtx,
    g1: &crate::policy::global::GlobalMandate,
    decimals: u8,
    now: i64,
    reads: &DayReads<'_>,
) -> (Option<U256>, Option<String>) {
    let global = match global_counters_at(ctx, g1, now, reads) {
        Ok(global) => global,
        Err(e) => {
            tracing::warn!(error = %e, "global spend aggregation failed — reading marked incomplete (increases fail closed)");
            return (
                None,
                Some(format!("fleet 24h spend aggregation failed: {e}")),
            );
        }
    };
    // A partial fleet aggregate must poison the reading, not shrink it: a safe dropped for a
    // missing accounting scale would make the global cap bind against a knowingly smaller sum.
    let why = global
        .is_incomplete()
        .then(|| spend_incomplete_reason(&global.unscalable));
    match crate::portfolio::Signed::parse_units(&global.spent_24h, decimals) {
        Ok(v) => (Some(v), why),
        Err(e) => {
            // The per-safe counter is strictly smaller than the fleet total under G1; keeping it silently
            // is the same fail-open as dropping a safe. Mark incomplete.
            tracing::warn!(
                error = %e,
                spent = %global.spent_24h,
                "global 24h spend does not convert at this safe's decimals — reading marked incomplete (increases fail closed)"
            );
            let why = format!(
                "the fleet 24h spend ({}) does not convert at this safe's decimals: {e}",
                global.spent_24h
            );
            (None, Some(why))
        }
    }
}

/// What counts against `machine`'s daily limit in the 24 h before `now`: every Safe of the signed
/// overall limits, or this Safe alone under limits of its own. `Err` when any part can't be read:
/// a smaller sum is never returned. With a later `now` it says what will still count by then, if
/// nothing else is spent.
pub(crate) fn day_used(
    ctx: &PipelineCtx,
    machine: &str,
    decimals: u8,
    now: i64,
) -> std::result::Result<U256, String> {
    let g1 = ctx.mandates.active_global();
    let guard = ctx.indexer.lock().unwrap();
    day_used_at(
        ctx,
        g1.as_ref(),
        machine,
        decimals,
        now,
        &DayReads::new(&guard, now),
    )
}

fn day_used_at(
    ctx: &PipelineCtx,
    g1: Option<&crate::policy::global::GlobalMandate>,
    machine: &str,
    decimals: u8,
    now: i64,
    reads: &DayReads<'_>,
) -> std::result::Result<U256, String> {
    if let Some(g) = g1 {
        return match fleet_day(ctx, g, decimals, now, reads) {
            (Some(spent), None) => Ok(spent),
            (_, why) => Err(why.unwrap_or_default()),
        };
    }
    let rows = reads
        .spends_since(machine, now - 86_400)
        .map_err(|e| e.to_string())?;
    let (spent, incomplete) = net_spend_window(
        &rows,
        |ref_id| reads.charge_ts(machine, ref_id).ok().flatten(),
        now - 86_400,
    );
    if incomplete.is_empty() {
        Ok(spent)
    } else {
        Err(incomplete.join("; "))
    }
}

/// When room under a daily `limit` comes back if nothing else is spent, and how much each time: the
/// next `count` times. The same total as [`day_used`], taken as of each time a charge leaves, from
/// one reading of the ledger. Room only grows while nothing is spent, so each next time is found
/// by halving.
pub(crate) fn day_frees_up(
    ctx: &PipelineCtx,
    machine: &str,
    decimals: u8,
    limit: U256,
    now: i64,
    count: usize,
) -> std::result::Result<Vec<(i64, U256)>, String> {
    use crate::policy::room;
    let g1 = ctx.mandates.active_global();
    let safes = match &g1 {
        Some(g) => g.mandate.safes.clone(),
        None => vec![machine.to_owned()],
    };
    let guard = ctx.indexer.lock().unwrap();
    let reads = DayReads::new(&guard, now);
    let mut leaves = std::collections::BTreeSet::new();
    for safe in &safes {
        let rows = reads
            .spends_since(safe, now - 86_400)
            .map_err(|e| e.to_string())?;
        // The window holds a charge for its whole last second.
        leaves.extend(rows.iter().map(|r| r.ts_unix + 86_401).filter(|t| *t > now));
    }
    let leaves: Vec<i64> = leaves.into_iter().collect();
    let left = |at| {
        let used = day_used_at(ctx, g1.as_ref(), machine, decimals, at, &reads)?;
        Ok::<_, String>(room::left(limit, used).unwrap_or_default())
    };
    let mut before = left(now)?;
    let mut frees = Vec::new();
    let mut from = 0;
    while frees.len() < count {
        // The first time in `from..` with more room than before.
        let (mut low, mut high) = (from, leaves.len());
        while low < high {
            let middle = low + (high - low) / 2;
            if left(leaves[middle])? > before {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        let Some(at) = leaves.get(low) else { break };
        let then = left(*at)?;
        frees.push((*at, then - before));
        before = then;
        from = low + 1;
    }
    Ok(frees)
}

/// The ledger's rows of the 24 h before a time, each read once. Later times see the same rows less
/// those that have left by then.
struct DayReads<'a> {
    store: &'a IndexerStore,
    since: i64,
    rows: std::cell::RefCell<std::collections::HashMap<String, Vec<crate::indexer::SpendRow>>>,
    charges: std::cell::RefCell<std::collections::HashMap<(String, String), Option<i64>>>,
    operations: std::cell::RefCell<
        std::collections::HashMap<String, Option<crate::indexer::store::OperationRow>>,
    >,
    scales: std::cell::RefCell<std::collections::HashMap<String, Option<u8>>>,
}

impl<'a> DayReads<'a> {
    fn new(store: &'a IndexerStore, now: i64) -> Self {
        Self {
            store,
            since: now - 86_400,
            rows: Default::default(),
            charges: Default::default(),
            operations: Default::default(),
            scales: Default::default(),
        }
    }

    /// `since` is never before the time this was made for.
    fn spends_since(&self, safe: &str, since: i64) -> Result<Vec<crate::indexer::SpendRow>> {
        debug_assert!(since >= self.since);
        let mut kept = self.rows.borrow_mut();
        if !kept.contains_key(safe) {
            let rows = self.store.spends_since(safe, self.since)?;
            kept.insert(safe.to_owned(), rows);
        }
        let rows = kept.get(safe).into_iter().flatten();
        Ok(rows.filter(|r| r.ts_unix >= since).cloned().collect())
    }

    fn charge_ts(&self, safe: &str, ref_id: &str) -> Result<Option<i64>> {
        let key = (safe.to_owned(), ref_id.to_owned());
        if let Some(ts) = self.charges.borrow().get(&key) {
            return Ok(*ts);
        }
        let ts = self.store.charge_ts(safe, ref_id)?;
        self.charges.borrow_mut().insert(key, ts);
        Ok(ts)
    }

    fn operation(&self, ref_id: &str) -> Option<crate::indexer::store::OperationRow> {
        let mut kept = self.operations.borrow_mut();
        kept.entry(ref_id.to_owned())
            .or_insert_with(|| self.store.get_operation(ref_id).ok().flatten())
            .clone()
    }

    /// The decimals of the Safe's accounting currency, as its latest snapshot has them.
    fn scale(&self, safe: &str) -> Option<u8> {
        let mut kept = self.scales.borrow_mut();
        *kept.entry(safe.to_owned()).or_insert_with(|| {
            let row = self.store.latest_snapshot(safe).ok().flatten()?;
            row.nav_decimals
        })
    }
}

/// What every Safe the signed limits name, and the acting one, sent to `recipient` in the last 24 h,
/// in `decimals`. Read as [`global_counters_for`] reads the fleet total: from the ledger by the
/// signed name, so a Safe no longer in config counts, each at the scale of its latest snapshot.
/// `Err` when any Safe's part can't be read: a smaller sum is never returned. With it, when the last
/// send that could not be matched to an address, and is counted in full, leaves the window.
fn fleet_sent_to(
    ctx: &PipelineCtx,
    g1: &crate::policy::global::GlobalMandate,
    acting: &str,
    recipient: alloy::primitives::Address,
    decimals: u8,
) -> std::result::Result<(U256, Option<i64>), String> {
    let since = chrono::Utc::now().timestamp() - 86_400;
    let key = recipient.to_checksum(None);
    let mut unmatched_until = None;
    let mut safes: std::collections::BTreeSet<&str> =
        g1.mandate.safes.iter().map(String::as_str).collect();
    safes.insert(acting);
    let guard = ctx.indexer.lock().unwrap();
    let mut parts = Vec::new();
    for safe in safes {
        let rows = guard
            .spends_since(safe, since)
            .map_err(|e| format!("{safe}: its 24h spend couldn't be read: {e}"))?;
        let (rows, unmatched) = rows_to_recipient(&rows, recipient, |ref_id| {
            let op = guard.get_operation(ref_id).ok().flatten();
            earlier_send(op.as_ref(), ctx.libraries.get(safe), recipient)
        });
        unmatched_until = unmatched_until.max(unmatched);
        let (sent, corrupt) = net_spend_window(
            &rows,
            |ref_id| guard.charge_ts(safe, ref_id).ok().flatten(),
            since,
        );
        if !corrupt.is_empty() {
            return Err(format!("{safe}: {}", corrupt.join("; ")));
        }
        let scale = guard
            .latest_snapshot(safe)
            .ok()
            .flatten()
            .and_then(|r| r.nav_decimals);
        parts.push(g1_contributor(safe, sent, scale)?);
    }
    let total = crate::policy::g1_runtime::aggregate_spend(&parts, &Default::default(), Vec::new());
    crate::portfolio::Signed::parse_units(&total.spent_24h, decimals)
        .map(|sent| (sent, unmatched_until))
        .map_err(|e| {
            format!(
                "the 24h total sent to {key} ({}) does not convert at this safe's decimals: {e}",
                total.spent_24h
            )
        })
}

/// The internal bridge sends in a Safe's 24 h window and what they were charged: each charge row
/// (`ref_id` = the send's op id) whose op is a bridge to a governed network that went out (in
/// flight or arrived), net of that send's own releases in the window, in the Safe's accounting
/// units. A send that failed or was refunded is not an internal transfer: its charge and release
/// stand as they are. M5: only a send to this same Safe's own address (`own`) on a governed network
/// is internal; any other recipient counts in full.
fn internal_bridge_charges(
    rows: &[crate::indexer::SpendRow],
    op: impl Fn(&str) -> Option<crate::indexer::store::OperationRow>,
    own: Option<alloy::primitives::Address>,
    governed_safes: &std::collections::BTreeSet<(u64, alloy::primitives::Address)>,
) -> (U256, Vec<String>) {
    let Some(own) = own else {
        return (U256::ZERO, Vec::new());
    };
    use crate::reliability::status as st;
    let mut total = U256::ZERO;
    let mut ops = Vec::new();
    for charge in rows.iter().filter(|r| r.kind != "release") {
        if ops.contains(&charge.ref_id) {
            continue;
        }
        let Some(o) = op(&charge.ref_id) else {
            continue;
        };
        let went_out = matches!(
            o.status.as_str(),
            st::PENDING | st::SEND_UNCONFIRMED | st::EXECUTED
        );
        let internal = o.kind == "bridge"
            && went_out
            && serde_json::from_str::<crate::bridges::PendingBridge>(&o.detail_json).is_ok_and(
                |p| {
                    p.recipient.parse::<alloy::primitives::Address>().ok() == Some(own)
                        && governed_safes.contains(&(p.dest_chain_id, own))
                },
            );
        if !internal {
            continue;
        }
        let sum = |kind_is_release: bool| {
            rows.iter()
                .filter(|r| r.ref_id == charge.ref_id && (r.kind == "release") == kind_is_release)
                .filter_map(|r| r.notional_raw.parse::<U256>().ok())
                .fold(U256::ZERO, |a, v| a + v)
        };
        total += sum(false).saturating_sub(sum(true));
        ops.push(charge.ref_id.clone());
    }
    (total, ops)
}

/// Net a machine's 24h spend window from its ledger rows. Pure, so the per-safe counters and
/// the G1 fleet aggregate share one netting rule:
///
/// - A corrupt row never silently shrinks or inflates the sum; it is returned as an
///   incompleteness reason and the cap fails closed on it.
/// - A release subtracts only when its charge is inside the window (`charge_ts`, joined by
///   `ref_id`), so a release cannot cancel spend the window never counted.
fn net_spend_window(
    rows: &[crate::indexer::SpendRow],
    charge_ts: impl Fn(&str) -> Option<i64>,
    window_start: i64,
) -> (U256, Vec<String>) {
    let mut spent = U256::ZERO;
    let mut incomplete: Vec<String> = Vec::new();
    for s in rows {
        let Ok(v) = s.notional_raw.parse::<U256>() else {
            incomplete.push(format!(
                "corrupt spend row (ref {}): notional `{}` does not parse",
                s.ref_id, s.notional_raw
            ));
            continue;
        };
        if s.kind == "release" {
            match charge_ts(&s.ref_id) {
                Some(ts) if ts >= window_start => spent = spent.saturating_sub(v),
                Some(_) => {} // charge aged out of the window with its spend
                None => incomplete.push(format!(
                    "orphaned release row (ref {}): no charge found to pair it with",
                    s.ref_id
                )),
            }
        } else {
            spent += v;
        }
    }
    (spent, incomplete)
}

/// Whether the action cadence counts across every Safe (the signed G1 limits, or a mixed
/// fleet's exits under them) rather than per Safe.
pub(crate) fn cadence_is_fleet_wide(ctx: &PipelineCtx) -> bool {
    matches!(
        ctx.mandates.schema_state(),
        crate::policy::g1_runtime::SchemaState::Global
            | crate::policy::g1_runtime::SchemaState::Mixed { .. }
    )
}

/// Per-safe counters. `recipient` is who the action under evaluation sends money to, when the
/// signed permission fixes it: its rolling-24h window is netted from the same ledger rows, filtered by the
/// recipient the charge recorded. Under G1, `policy_for` replaces it with [`fleet_sent_to`].
fn counters_for(
    ctx: &PipelineCtx,
    machine: &str,
    ccy_decimals: u8,
    recipient: Option<alloy::primitives::Address>,
) -> Result<Counters> {
    let now = chrono::Utc::now().timestamp();
    // Resolved before the indexer lock: `schema_state` takes the registry's own locks, and taking
    // two in an order nothing else guarantees risks a deadlock.
    // A mixed fleet's exits are decided under the signed G1 document, so they count against its
    // fleet-wide cadence.
    let fleet_wide_cadence = cadence_is_fleet_wide(ctx);
    let guard = ctx.indexer.lock().unwrap();
    let spends = guard.spends_since(machine, now - 86_400)?;
    let (spent, mut incomplete) = net_spend_window(
        &spends,
        |ref_id| guard.charge_ts(machine, ref_id).ok().flatten(),
        now - 86_400,
    );
    let mut unmatched_until = None;
    let spent_24h_to_recipient = recipient.map(|r| {
        let key = r.to_checksum(None);
        let (rows, unmatched) = rows_to_recipient(&spends, r, |ref_id| {
            let op = guard.get_operation(ref_id).ok().flatten();
            earlier_send(op.as_ref(), ctx.libraries.get(machine), r)
        });
        unmatched_until = unmatched;
        let (to_r, inc) = net_spend_window(
            &rows,
            |ref_id| guard.charge_ts(machine, ref_id).ok().flatten(),
            now - 86_400,
        );
        incomplete.extend(inc.into_iter().map(|m| format!("recipient {key}: {m}")));
        to_r
    });
    let _ = ccy_decimals;
    Ok(Counters {
        spent_24h_raw: spent,
        spent_24h_to_recipient,
        unmatched_until,
        spend_incomplete: (!incomplete.is_empty()).then(|| incomplete.join("; ")),
        // Cadence counts fleet-wide under G1 and per-safe under the per-chain schema, as each
        // document means; a global cap counted per machine would permit N times the cap.
        actions_last_hour: if fleet_wide_cadence {
            guard.executions_since_all(now - 3_600)?
        } else {
            guard.executions_since(machine, now - 3_600)?
        },
        actions_last_day: if fleet_wide_cadence {
            guard.executions_since_all(now - 86_400)?
        } else {
            guard.executions_since(machine, now - 86_400)?
        },
        breaker: None,    // filled by policy_for (needs NAV + mandate params)
        unmeasured: None, // filled by policy_for (needs the action's position)
    })
}

/// Breaker evaluation for a machine: params from the mandate, cooldown from the machine's last
/// snapshot guardrails (fallback 60 s), cumulative threshold = max_window_loss_bps_of_nav × NAV when known.
pub fn breaker_for(
    ctx: &PipelineCtx,
    machine: &str,
    mandate: &crate::policy::Mandate,
    nav_raw: Option<crate::portfolio::Signed>,
    now: i64,
) -> crate::error::Result<Option<breaker::BreakerStatus>> {
    // Displays only: the cooldown the last snapshot read.
    let cooldown_s = ctx
        .indexer
        .lock()
        .unwrap()
        .latest_snapshot(machine)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s.guardrails_json).ok())
        .and_then(|g| g["instr_cooldown_s"].as_u64());
    breaker_with(ctx, machine, mandate, nav_raw, cooldown_s, now)
}

/// [`breaker_for`] with the module cooldown given. An action passes the one confirmed at its
/// facts block, never the snapshot's. `None` (a module without the read) keeps the 60 s fallback.
pub fn breaker_with(
    ctx: &PipelineCtx,
    machine: &str,
    mandate: &crate::policy::Mandate,
    nav_raw: Option<crate::portfolio::Signed>,
    cooldown_s: Option<u64>,
    now: i64,
) -> crate::error::Result<Option<breaker::BreakerStatus>> {
    // Explicit signed G1 Off affects only consumer A. Do not evaluate/reset
    // its saved trip history, and never change the independent watchdog.
    if !mandate.circuit_breaker_enabled() {
        return Ok(None);
    }
    let params = mandate.effective_circuit_breaker();
    let cooldown_s = cooldown_s.unwrap_or(60);
    // A percentage of NAV needs a positive NAV: a non-positive NAV leaves the cumulative-loss arm
    // without a threshold, while the breaker's other arms (consecutive losses, cooldown) still run.
    let max_window_loss_raw = nav_raw.filter(|n| n.is_positive()).map(|nav| {
        nav.abs() * U256::from(params.max_window_loss_bps_of_nav) / U256::from(10_000u64)
    });
    breaker::open_losses::judge(
        &ctx.indexer,
        machine,
        &params,
        cooldown_s,
        max_window_loss_raw,
        nav_raw.is_some(),
        now,
    )?;
    // A NAV that couldn't be read never auto-clears a trip.
    breaker::current_status_with(
        &ctx.indexer,
        machine,
        &params,
        cooldown_s,
        max_window_loss_raw,
        nav_raw.is_some(),
        now,
    )
    .map(Some)
}

/// A resolved call plus pipeline notes the caller must surface (e.g. the auto-re-quote record).
#[derive(Debug)]
pub struct ResolvedCall {
    pub call: CallSpec,
    pub requote: Option<serde_json::Value>,
    /// The claim words for a rewards-claim harvest, prepared for this Safe at resolve time and
    /// filled into the leaf by `build_governed_call`. Never part of the agent's call spec.
    pub claim: Option<crate::writes::reward_claim::PreparedClaim>,
}

impl ResolvedCall {
    fn plain(call: CallSpec) -> Self {
        Self {
            call,
            requote: None,
            claim: None,
        }
    }
}

/// Resolve the exact bridge recipient for both the executable call and its pending ledger row.
/// An invalid explicit address is refused, never defaulted.
pub fn resolve_bridge_recipient(
    settings: &Settings,
    cfg: &MachineConfig,
    order: &crate::writes::BridgeOrderArgs,
) -> Result<Address> {
    if let Some(recipient) = &order.recipient {
        return recipient
            .parse()
            .map_err(|e| Error::InvalidParams(format!("invalid bridge recipient: {e}")));
    }
    let dest_chain_id = crate::chain::chain_id_for(&order.dest_chain).ok_or_else(|| {
        Error::InvalidParams(format!("unknown bridge destination {}", order.dest_chain))
    })?;
    let input_token = order
        .input_token
        .parse::<Address>()
        .map_err(|e| Error::InvalidParams(format!("invalid bridge input token: {e}")))?;
    Ok(crate::bridges::configured_recipient(
        settings,
        cfg,
        order.bridge_id,
        Some(input_token),
        dest_chain_id,
    ))
}

/// A LayerZero send, in plain words.
pub(crate) const BRIDGE_LZ_UNAVAILABLE: &str = "Orbit can't send through LayerZero yet, so \
     nothing was sent. Send USDC instead; get_setup_bridge_eligibility shows whether that route \
     is ready.";

/// The typed code of [`across_off`].
pub(crate) const BRIDGE_ACROSS_OFF: &str = "bridge_across_off";

/// A new Across send, in plain words, with the way that works.
pub(crate) const BRIDGE_ACROSS_OFF_WORDS: &str = "Orbit no longer starts transfers through \
     Across, so nothing was sent. Swap to USDC, send the USDC to the other network, then swap \
     back there; get_setup_bridge_eligibility shows whether the USDC route is ready.";

/// No new transfer goes out through Across, however the call is written. Transfers sent earlier
/// are still followed, and so are their refunds (`bridges::resolve`).
fn across_off() -> Error {
    Error::InputRefused {
        code: BRIDGE_ACROSS_OFF,
        message: BRIDGE_ACROSS_OFF_WORDS.into(),
    }
}

/// The typed code of [`harvest_swap_orders_refused`].
pub(crate) const HARVEST_SWAP_ORDERS: &str = "harvest_swap_orders";

/// A harvest with swap orders, in plain words, with the way that works.
pub(crate) const HARVEST_SWAP_ORDERS_WORDS: &str = "A harvest takes no swap orders, so nothing \
     was sent. Harvest first, then swap with get_swap_quote.";

fn harvest_swap_orders_refused() -> Error {
    Error::InputRefused {
        code: HARVEST_SWAP_ORDERS,
        message: HARVEST_SWAP_ORDERS_WORDS.into(),
    }
}

/// The typed code of [`raw_swap_refused`].
pub(crate) const RAW_SWAP_ORDER: &str = "raw_swap_order";

/// A raw call to the module's own swap, in plain words, with the way that works.
pub(crate) const RAW_SWAP_ORDER_WORDS: &str = "A swap needs a quote, so nothing was sent. Get one \
     with get_swap_quote and pass its quote_id.";

fn raw_swap_refused() -> Error {
    Error::InputRefused {
        code: RAW_SWAP_ORDER,
        message: RAW_SWAP_ORDER_WORDS.into(),
    }
}

/// Whether the call is a raw call to this Safe's module that starts its swap, whether or not the
/// rest of its data decodes.
fn raw_module_swap(cfg: &MachineConfig, call: &CallSpec) -> bool {
    use alloy::sol_types::SolCall;
    let CallSpec::Raw { to, data, .. } = call else {
        return false;
    };
    let (Ok(to), Ok(data)) = (to.parse::<Address>(), crate::writes::build::parse_hex(data)) else {
        return false;
    };
    to == cfg.module && data.starts_with(&IMakinaXModule::swapCall::SELECTOR)
}

/// Whether the call is a harvest that carries swap orders, written as a harvest or as a raw call to
/// this Safe's module. It looks at the call alone: no action name, no package, nothing read. A raw
/// harvest whose data doesn't decode counts as carrying them.
fn harvest_with_swap_orders(cfg: &MachineConfig, call: &CallSpec) -> bool {
    use alloy::sol_types::SolCall;
    match call {
        CallSpec::Harvest { swap_orders, .. } => !swap_orders.is_empty(),
        CallSpec::Raw { to, data, .. } => {
            // Read the way `writes::build` reads them; what it can't read is never built.
            let (Ok(to), Ok(data)) = (to.parse::<Address>(), crate::writes::build::parse_hex(data))
            else {
                return false;
            };
            to == cfg.module
                && data.starts_with(&IMakinaXModule::harvestCall::SELECTOR)
                && !IMakinaXModule::harvestCall::abi_decode(&data)
                    .is_ok_and(|c| c.swapOrders.is_empty())
        }
        _ => false,
    }
}

/// Whether a raw call is the module's own bridge send through Across.
fn raw_across_send(cfg: &MachineConfig, call: &CallSpec) -> bool {
    crate::setup::preflight::decode_bridge_order(cfg, call).is_some_and(|order| {
        crate::bridges::BridgeKind::from_id(order.bridgeId)
            == Some(crate::bridges::BridgeKind::AcrossV4)
    })
}

/// A bridge that would send more than the Safe holds is refused before the fork run, in plain
/// words. A balance that can't be read blocks nothing; the simulation still decides.
async fn refuse_short_bridge(
    ctx: &PipelineCtx,
    cfg: &MachineConfig,
    order: &crate::writes::build::BridgeOrderArgs,
) -> Result<()> {
    let (Ok(token), Ok(amount)) = (
        order.input_token.parse::<Address>(),
        order.input_amount.parse::<U256>(),
    ) else {
        return Ok(());
    };
    let Ok(provider) = ctx.providers.get(&cfg.chain) else {
        return Ok(());
    };
    let held = crate::onboard::swap_exec::read_balance(
        provider,
        crate::onboard::swap_exec::balance_read(token, cfg.safe),
    )
    .await;
    let Some(held) = held.filter(|h| *h < amount) else {
        return Ok(());
    };
    let erc = crate::chain::module::IERC20::new(token, provider);
    let within = std::time::Duration::from_secs(4);
    let (symbol, decimals) = tokio::join!(
        tokio::time::timeout(within, async { erc.symbol().call().await.ok() }),
        tokio::time::timeout(within, async { erc.decimals().call().await.ok() }),
    );
    let symbol = symbol
        .ok()
        .flatten()
        .as_deref()
        .and_then(crate::onboard::swap_exec::safe_symbol);
    Err(Error::InvalidParams(short_bridge_words(
        held,
        decimals.ok().flatten(),
        symbol.as_deref(),
    )))
}

/// A bridge whose minimum gives up more than the module allows for this bridge is refused before the
/// test run, with both figures and the smallest minimum that fits. It is the module's own rule, and
/// like the module it applies only while the module isn't open. A mode or limit that can't be read
/// decides nothing: the test run does, as before.
async fn refuse_bridge_over_loss(
    ctx: &PipelineCtx,
    cfg: &MachineConfig,
    order: &crate::writes::build::BridgeOrderArgs,
    amount: U256,
    minimum: U256,
) -> Result<()> {
    let Ok(provider) = ctx.providers.get(&cfg.chain) else {
        return Ok(());
    };
    let module = crate::chain::module::IMakinaXModule::new(cfg.module, provider);
    let (mode, limit) = (
        module.operatingMode(),
        module.getMaxBridgeLossBps(order.bridge_id),
    );
    let within = std::time::Duration::from_secs(4);
    let Ok((Ok(mode), Ok(limit))) =
        tokio::time::timeout(within, async { tokio::join!(mode.call(), limit.call()) }).await
    else {
        return Ok(());
    };
    match bridge_loss_words(&crate::portfolio::mode_label(mode), amount, minimum, limit) {
        Some(words) => Err(Error::InvalidParams(words)),
        None => Ok(()),
    }
}

/// The refusal for a USDC bridge that accepts a larger loss than `limit_bps`, or `None` when it fits
/// or the module doesn't check it (`mode` "OPEN", or one Orbit doesn't know).
pub(crate) fn bridge_loss_words(
    mode: &str,
    amount: U256,
    minimum: U256,
    limit_bps: U256,
) -> Option<String> {
    if !matches!(mode, "FENCED" | "WALLED") {
        return None;
    }
    let whole = U256::from(10_000u64);
    let kept = whole.checked_sub(limit_bps)?;
    let smallest = amount.checked_mul(kept)?.div_ceil(whole);
    if minimum >= smallest {
        return None;
    }
    let accepted = limit_refusal::loss_bps(amount, minimum)?;
    let limit = u64::try_from(limit_bps).ok()?;
    // CCTP carries USDC only, which has 6 decimals.
    let usdc = |raw| crate::onboard::swap_exec::units(raw, 6);
    Some(format!(
        "This move would accept a loss of up to {}, and the limit for a move to another network is \
         {}. Nothing was sent. Of {} USDC, at least {} USDC has to arrive: give that as the minimum. \
         If the bridge's fee is higher than that, only the Safe owner can change the limit.",
        crate::refusals::bps_words(accepted),
        crate::refusals::bps_words(limit),
        usdc(amount),
        usdc(smallest),
    ))
}

/// The words for a bridge larger than the Safe's balance.
pub(crate) fn short_bridge_words(held: U256, decimals: Option<u8>, symbol: Option<&str>) -> String {
    match (decimals, symbol) {
        (Some(d), Some(sym)) => format!(
            "Your Safe holds {} {sym}, less than this transfer would send, so nothing was sent. \
             Add {sym} or send a smaller amount.",
            crate::onboard::swap_exec::units(held, d)
        ),
        _ => "Your Safe holds less of this token than this transfer would send, so nothing was \
              sent. Add more of it or send a smaller amount."
            .into(),
    }
}

/// Where a bridge would land, judged against this setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BridgeDestination {
    /// One of this setup's Safes on the destination network.
    Safe,
    /// A recipient the owner set for this lane (`bridge_intents`); the module must also allow it
    /// on that network (chain id here).
    OwnerRecipient(u64),
    Refused(DestinationGap),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DestinationGap {
    /// No Safe of this setup is on the destination network.
    NoSafeThere,
    /// The recipient is neither one of the Safes there nor a recipient the
    /// owner set up for this lane (or the module doesn't allow it).
    NotAllowed,
}

/// A bridge lands only on a configured Safe on the destination network, or on a recipient the
/// owner configured for this exact lane (bridge id, input token, destination).
pub(crate) fn bridge_destination(
    settings: &Settings,
    cfg: &MachineConfig,
    order: &crate::writes::BridgeOrderArgs,
    recipient: Address,
) -> BridgeDestination {
    let Some(dest_id) = crate::chain::chain_id_for(&order.dest_chain) else {
        return BridgeDestination::Refused(DestinationGap::NoSafeThere);
    };
    let safes_there: Vec<Address> = settings
        .machines
        .values()
        .filter(|m| crate::chain::chain_id_for(&m.chain) == Some(dest_id) && !m.safe.is_zero())
        .map(|m| m.safe)
        .collect();
    if safes_there.contains(&recipient) {
        return BridgeDestination::Safe;
    }
    let input = order.input_token.parse::<Address>().ok();
    let owner_set = cfg.bridge_intents.iter().any(|intent| {
        intent.bridge_id == order.bridge_id
            && Some(intent.input_token) == input
            && crate::chain::chain_id_for(&intent.dest_chain) == Some(dest_id)
            && intent.recipient == Some(recipient)
    });
    if owner_set && !recipient.is_zero() {
        return BridgeDestination::OwnerRecipient(dest_id);
    }
    BridgeDestination::Refused(if safes_there.is_empty() {
        DestinationGap::NoSafeThere
    } else {
        DestinationGap::NotAllowed
    })
}

/// The typed refusal for a destination Orbit can't track, in plain words.
pub(crate) fn bridge_destination_refused(d: BridgeDestination, dest_chain: &str) -> Error {
    let network = crate::kit_chain::display_name(dest_chain);
    match d {
        BridgeDestination::Refused(DestinationGap::NoSafeThere) => Error::InputRefused {
            code: "bridge_destination_no_safe",
            message: format!(
                "You don't have a Safe on {network} that Orbit looks after, so nothing was sent. \
                 Add {network} first, or move the money to a network where you have a Safe."
            ),
        },
        _ => Error::InputRefused {
            code: "bridge_recipient_not_allowed",
            message: format!(
                "That address isn't your Safe on {network} or a recipient you set up for this \
                 move, so nothing was sent. Send it to your Safe on {network} instead."
            ),
        },
    }
}

/// Resolve a CallSpec into an executable one. For swaps: quote_id → fresh quote from the store →
/// configured swapperId → on-chain target verification (getSwapperTargets must match the quoted
/// router) → materialized SwapOrderArgs. A quote that expired between simulation and execution
/// is auto-re-quoted once with identical parameters, and the re-quote is recorded in the result.
/// Raw orders without a quote_id are dev-mode only, and so are a harvest's swap orders; the same
/// holds for both written as a raw call. A bridge is checked here, and a new Across send refused,
/// written as a bridge or as a raw call. Other specs pass through untouched.
pub async fn resolve_call(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    call: &CallSpec,
) -> Result<ResolvedCall> {
    if raw_across_send(cfg, call) {
        return Err(across_off());
    }
    // Before anything is read: simulate, execute and an approved review all resolve here.
    if !ctx.settings.mcp.dev_mode {
        if harvest_with_swap_orders(cfg, call) {
            return Err(harvest_swap_orders_refused());
        }
        if raw_module_swap(cfg, call) {
            return Err(raw_swap_refused());
        }
    }
    if let CallSpec::Bridge { order } = call {
        let kind = crate::bridges::BridgeKind::from_id(order.bridge_id).ok_or_else(|| {
            Error::InvalidParams(format!(
                "unknown bridgeId {}: not a recognized bridge encoder id",
                order.bridge_id
            ))
        })?;
        // Ids come from `BridgeKind`, never spelled out here.
        match kind {
            // CCTP is buildable: the claim step is a plain transaction to Circle's MessageTransmitterV2 on
            // the destination, permissionless because `destinationCaller` is bytes32(0) and the recipient
            // is fixed in the attested message. `writes::build` validates USDC-only and derives the path
            // from minOutputAmount.
            crate::bridges::BridgeKind::CctpV2 => {}
            crate::bridges::BridgeKind::LzV2 => {
                // Plain words, naming no other bridge that may be refused too.
                return Err(Error::InvalidParams(BRIDGE_LZ_UNAVAILABLE.into()));
            }
            // Before anything is read: simulate, execute and an approved review all resolve here.
            crate::bridges::BridgeKind::AcrossV4 => return Err(across_off()),
        }
        crate::chain::chain_id_for(&order.dest_chain).ok_or_else(|| {
            Error::InvalidParams(format!(
                "unknown dest_chain \"{}\": not resolvable via chain_id_for",
                order.dest_chain
            ))
        })?;
        refuse_short_bridge(ctx, cfg, order).await?;
        let mut order = order.clone();
        let recipient = resolve_bridge_recipient(&ctx.settings, cfg, &order)?;
        // The money must land somewhere Orbit is set up to track and claim it: one of this setup's
        // Safes on that network, or a bridge recipient the owner configured that the module allows
        // there. Refused before any simulation.
        match bridge_destination(&ctx.settings, cfg, &order, recipient) {
            BridgeDestination::Safe => {}
            BridgeDestination::OwnerRecipient(dest_id) => {
                let module = crate::chain::module::IMakinaXModule::new(
                    cfg.module,
                    ctx.providers.get(&cfg.chain)?,
                );
                match module
                    .isWhitelistedRecipient(U256::from(dest_id), recipient)
                    .call()
                    .await
                {
                    Ok(true) => {}
                    Ok(false) => {
                        return Err(bridge_destination_refused(
                            BridgeDestination::Refused(DestinationGap::NotAllowed),
                            &order.dest_chain,
                        ));
                    }
                    Err(_) => {
                        return Err(Error::Rpc(format!(
                            "Orbit couldn't check right now whether this address may receive \
                             money on {}. Nothing was sent. Try again in a moment.",
                            crate::kit_chain::display_name(&order.dest_chain),
                        )));
                    }
                }
            }
            refused @ BridgeDestination::Refused(_) => {
                return Err(bridge_destination_refused(refused, &order.dest_chain));
            }
        }
        order.recipient = Some(format!("{recipient:?}"));
        if matches!(kind, crate::bridges::BridgeKind::CctpV2) {
            let dest_id = crate::chain::chain_id_for(&order.dest_chain).expect("checked above");
            let installed =
                crate::packages::registry::PackageRegistry::new(ctx.settings.registry_dir())
                    .list(machine)
                    .unwrap_or_default();
            let scope = crate::bridges::selection::BridgeScope::for_machine(
                &ctx.providers,
                cfg,
                &installed,
            )
            .await;
            let route = crate::bridges::metadata::route_for_machine(
                &ctx.settings,
                machine,
                &scope,
                dest_id,
            )?;
            let bad = |e| Error::InvalidParams(format!("invalid CCTP order: {e}"));
            let input = order.input_token.parse::<Address>().map_err(bad)?;
            let output = order.output_token.parse::<Address>().map_err(bad)?;
            let amount = order
                .input_amount
                .parse::<U256>()
                .map_err(|e| Error::InvalidParams(e.to_string()))?;
            let minimum = order
                .min_output_amount
                .parse::<U256>()
                .map_err(|e| Error::InvalidParams(e.to_string()))?;
            crate::bridges::cctp::validate_route(
                &route,
                input,
                output,
                amount,
                minimum,
                order.cctp_finality()?,
            )?;
            refuse_bridge_over_loss(ctx, cfg, &order, amount, minimum).await?;
            let source = ctx.providers.get(&cfg.chain)?;
            let destination = ctx.providers.get(&order.dest_chain)?;
            let (block, _) = crate::bridges::metadata_rpc::verify_route(
                source,
                destination,
                Some(cfg.module),
                &route,
            )
            .await?;
            let recipient = order
                .recipient
                .as_ref()
                .expect("resolved above")
                .parse::<Address>()
                .map_err(bad)?;
            crate::bridges::metadata_rpc::verify_encoding(
                source, block, &route, recipient, amount, minimum,
            )
            .await?;
        }
        return Ok(ResolvedCall::plain(CallSpec::Bridge { order }));
    }
    // A harvest whose leaf declares `MerklClaimData` claims this Safe's rewards. The words are
    // fetched and checked here (`writes::reward_claim`) on every resolve, and the receipt binds the
    // exact words. Nothing to claim is a typed `nothing_to_claim` the tools answer as a result.
    if let CallSpec::Harvest { action, .. } = call
        && let Some(a) = ctx
            .lib(machine)
            .ok()
            .and_then(|lib| lib.iter().find(|a| &a.qualified_name == action))
        && crate::writes::reward_claim::is_reward_claim(a)
    {
        let provider = ctx.providers.get(&cfg.chain)?;
        let claim = crate::writes::reward_claim::prepare(
            provider,
            a,
            cfg.safe,
            &cfg.chain,
            crate::writes::reward_claim::MERKL_API_URL,
        )
        .await?
        .ok_or_else(|| Error::InputRefused {
            code: crate::writes::reward_claim::NOTHING_TO_CLAIM,
            message: crate::writes::reward_claim::NOTHING_TO_CLAIM_WORDS.into(),
        })?;
        return Ok(ResolvedCall {
            call: call.clone(),
            requote: None,
            claim: Some(claim),
        });
    }
    let CallSpec::Swap { quote_id, order } = call else {
        return Ok(ResolvedCall::plain(call.clone()));
    };
    match (quote_id, order) {
        (None, Some(_)) => {
            if !ctx.settings.mcp.dev_mode {
                return Err(Error::InvalidParams(
                    "raw swap orders are dev-mode only — use get_swap_quote and pass quote_id"
                        .into(),
                ));
            }
            Ok(ResolvedCall::plain(call.clone()))
        }
        (Some(id), _) => {
            // `asked` is the request the quote answers: the stored quote is this product's record of it;
            // a re-quote must answer the expired quote's question.
            let (quote, requote, asked) = match ctx.quotes.get_fresh(id, machine) {
                Ok(q) => {
                    let asked = (q.input_token, q.output_token, q.input_amount);
                    (q, None, asked)
                }
                Err(Error::QuoteStale { age_s, ttl_s }) => {
                    let old = ctx.quotes.get_even_if_stale(id, machine)?;
                    let req = crate::quotes::QuoteRequest {
                        chain: &cfg.chain,
                        input_token: old.input_token,
                        output_token: old.output_token,
                        input_amount: old.input_amount,
                        slippage_bps: old.slippage_bps as u64,
                        module: cfg.module,
                    };
                    let (fresh, _) = crate::quotes::best_quote(&ctx.adapters, &req).await?;
                    tracing::info!(machine, age_s, "quote expired mid-pipeline; auto-re-quoted");
                    let note = serde_json::json!({
                        "auto_requoted": true,
                        "reason": format!("quote {id} expired ({age_s}s ≥ ttl {ttl_s}s) between simulation and execution; re-quoted once with identical parameters"),
                        "previous": { "adapter": old.adapter, "min_out": old.min_out.to_string(), "expected_out": old.expected_out.to_string() },
                        "fresh": { "adapter": fresh.adapter, "min_out": fresh.min_out.to_string(), "expected_out": fresh.expected_out.to_string() },
                    });
                    (
                        fresh,
                        Some(note),
                        (old.input_token, old.output_token, old.input_amount),
                    )
                }
                Err(e) => return Err(e),
            };
            let swapper_id = match cfg.swappers.get(quote.adapter) {
                Some(id) => *id,
                // Distinct from the on-chain mismatch below: the config mapping is missing. Suggest the
                // conventional id; the error says registration on-chain alone won't fix this.
                None => {
                    // Targeted re-read before refusing: the mapping may have been added to the config file after
                    // this snapshot was taken, so re-read the same config path the server booted from. (On-chain
                    // targets are read fresh per call, below.)
                    let rechecked = crate::settings::Settings::load().ok().and_then(|s| {
                        s.machines
                            .get(machine)
                            .and_then(|m| m.swappers.get(quote.adapter).copied())
                    });
                    match rechecked {
                        Some(id) => {
                            tracing::info!(
                                machine,
                                adapter = quote.adapter,
                                swapper_id = id,
                                "swapper mapping found on config re-read (was missing from the boot-time snapshot); \
                                 call refresh_state to apply the rest of the edited config"
                            );
                            id
                        }
                        // The id in the remedy is read off the module, not suggested from a convention.
                        None => {
                            return Err(swapper_not_configured_err(ctx, machine, cfg, &quote).await);
                        }
                    }
                }
            };
            // On-chain verification: registered targets must match the quote.
            let provider = ctx.providers.get(&cfg.chain)?;
            let module = IMakinaXModule::new(cfg.module, provider);
            let targets = module
                .getSwapperTargets(swapper_id)
                .call()
                .await
                .map_err(|e| Error::Rpc(format!("getSwapperTargets({}): {}", swapper_id, e)))?;
            if targets.approvalTarget != quote.approval_target
                || targets.executionTarget != quote.execution_target
            {
                return Err(swapper_mismatch_err(
                    machine, cfg, &quote, swapper_id, &targets,
                ));
            }
            // Fetched data against the request, before it becomes an order (`makinax::ext`). The router
            // and spender are the ones the module registered for this id, so only a token or amount other
            // than the one asked for can be refused here.
            let (input_token, output_token, input_amount) = asked;
            makinax::ext::validate_swap_quote_with_spenders(
                &quote,
                &makinax::ext::SwapExpectation {
                    module: cfg.module,
                    swapper_target: targets.executionTarget,
                    input_token,
                    output_token,
                    input_amount,
                },
                &[targets.approvalTarget],
            )?;
            Ok(ResolvedCall {
                claim: None,
                call: CallSpec::Swap {
                    quote_id: None,
                    order: Some(crate::writes::SwapOrderArgs {
                        swapper_id,
                        input_token: format!("{:?}", quote.input_token),
                        output_token: format!("{:?}", quote.output_token),
                        input_amount: quote.input_amount.to_string(),
                        min_output_amount: quote.min_out.to_string(),
                        data: format!("0x{}", alloy::primitives::hex::encode(&quote.data)),
                    }),
                },
                requote,
            })
        }
        (None, None) => Err(Error::InvalidParams(
            "swap needs either quote_id (preferred) or a raw order (dev-mode)".into(),
        )),
    }
}

fn build_governed_call(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    call: &CallSpec,
    claim: Option<&crate::writes::reward_claim::PreparedClaim>,
) -> Result<crate::writes::BuiltCall> {
    if let Some(claim) = claim {
        return crate::writes::build::build_reward_claim(cfg, lib, call, claim);
    }
    let route = if let CallSpec::Bridge { order } = call
        && order.bridge_id == crate::bridges::BridgeKind::CctpV2.id()
    {
        let dest = crate::chain::chain_id_for(&order.dest_chain)
            .ok_or_else(|| Error::InvalidParams("unknown CCTP destination chain".into()))?;
        // The send's validation above read this module's registry.
        Some(crate::bridges::metadata::route_for_machine(
            &ctx.settings,
            machine,
            &crate::bridges::selection::BridgeScope::cached(cfg),
            dest,
        )?)
    } else {
        None
    };
    crate::writes::build::build_call_with_cctp(cfg, lib, call, route.as_ref())
}

/// A re-quote must answer the question it was asked: same tokens, same amount (`makinax::ext`).
/// Its router is checked against the module's registration in `resolve_call`.
fn check_requote_answers(
    req: &crate::quotes::QuoteRequest<'_>,
    fresh: &crate::quotes::Quote,
) -> Result<()> {
    use makinax::ext::check_field;
    check_field("input_token", req.input_token, fresh.input_token)?;
    check_field("output_token", req.output_token, fresh.output_token)?;
    check_field("input_amount", req.input_amount, fresh.input_amount)?;
    Ok(())
}

fn set_targets_calldata(quote: &crate::quotes::Quote, swapper_id: u16) -> String {
    use alloy::sol_types::SolCall;
    let calldata = IMakinaXModule::setSwapperTargetsCall {
        swapperId: swapper_id,
        approvalTarget: quote.approval_target,
        executionTarget: quote.execution_target,
    }
    .abi_encode();
    format!("0x{}", alloy::primitives::hex::encode(calldata))
}

/// The config-half refusal, with its remedy read off the chain.
///
/// The module's ids are scanned first, and the answer decides which remedy exists: a config
/// line alone, both halves, or an explicit "cannot tell".
async fn swapper_not_configured_err(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    quote: &crate::quotes::Quote,
) -> Error {
    use crate::chain::swappers;

    let configured: Vec<u16> = cfg.swappers.values().copied().collect();
    let scan = match ctx.providers.get(&cfg.chain) {
        Ok(p) => swappers::scan(p, cfg.module, &configured).await,
        Err(e) => swappers::all_unreadable(format!("no provider for chain {}: {e}", cfg.chain)),
    };
    render_swapper_not_configured(machine, cfg, quote, &scan)
}

/// The rendering, separated from the read so a test can hand it any chain state without a live endpoint.
fn render_swapper_not_configured(
    machine: &str,
    cfg: &MachineConfig,
    quote: &crate::quotes::Quote,
    scan: &crate::chain::swappers::Scan,
) -> Error {
    use crate::chain::swappers::RouterLookup;

    let router = format!("{:?}", quote.execution_target);
    let module = format!("{:?}", cfg.module);
    let lookup = scan.lookup(quote.execution_target);
    let line = |id: u16| {
        format!(
            "[safes.{machine}.swappers]\n{adapter} = {id}",
            adapter = quote.adapter
        )
    };
    let (swapper_id, calldata, remedy) = match &lookup {
        // Chain-derived: one local line, and explicitly no transaction. Naming a registration call
        // here would give a second id pointing at the same router.
        RouterLookup::Registered(id) => (
            Some(*id),
            None,
            format!(
                "Router {router} IS ALREADY REGISTERED on module {module} under swapperId {id} ({scanned}), so NO Safe transaction is needed and none is offered: registering it again under another id would leave config and chain divergent. The entire fix is one LOCAL config line — add\n{line}\n(the `add_swapper_mapping` tool writes it with a backup) then call refresh_state (no restart).",
                scanned = crate::chain::swappers::range_note(scan),
                line = line(*id),
            ),
        ),
        RouterLookup::Absent { free_id } => (
            Some(*free_id),
            Some(set_targets_calldata(quote, *free_id)),
            format!(
                "Router {router} was not found among the scanned swapper IDs on module {module} ({scanned}), so both halves are missing. Step 1 (Safe, once per router): call module.setSwapperTargets({free_id}, {router}, {router}); Tx Builder: to={module}, data={data}. Step 2 (local config): add\n{line}\nthen call refresh_state. swapperId {free_id} is free — Orbit read the ids rather than assuming one.",
                scanned = crate::chain::swappers::range_note(scan),
                data = set_targets_calldata(quote, *free_id),
                line = line(*free_id),
            ),
        ),
        // A failed read is not permission to act, so nothing is derived here: no id, no calldata, no
        // config snippet, only the order to do it in. Calldata exists only when Orbit read the chain
        // and found nothing registered.
        RouterLookup::NoFreeSlot => (
            None,
            None,
            format!(
                "No verified empty swapper ID on module {module} ({}). Read a further explicit candidate ID before proposing registration; unscanned IDs are not assumed free.",
                crate::chain::swappers::range_note(scan)
            ),
        ),
        RouterLookup::Unknown { unreadable } => (
            None,
            None,
            format!(
                "Orbit could NOT read this module's registered swapperIds ({scanned}; unreadable: {unreadable:?}), so it does NOT know whether {router} is already registered — and a failed read is not permission to register, so no id and no calldata are offered. In order: (1) read getSwapperTargets(<id>) on {module} for the ids above; (2) if one already returns {router}, add\n[safes.{machine}.swappers]\n{adapter} = <that id>\nand send NOTHING; (3) only if none does, have the Safe call setSwapperTargets(<a free id>, {router}, {router}) and map the same id. Re-running this swap once the RPC recovers derives all of it instead.",
                scanned = crate::chain::swappers::range_note(scan),
                adapter = quote.adapter,
            ),
        ),
    };
    Error::SwapperNotConfigured {
        machine: machine.to_string(),
        adapter: quote.adapter.to_string(),
        swapper_id,
        registration: lookup.label(),
        router,
        module,
        calldata,
        remedy,
    }
}

fn swapper_mismatch_err(
    machine: &str,
    cfg: &MachineConfig,
    quote: &crate::quotes::Quote,
    swapper_id: u16,
    registered: &crate::chain::module::IMakinaXModule::getSwapperTargetsReturn,
) -> Error {
    Error::SwapperNotRegistered {
        machine: machine.to_string(),
        adapter: quote.adapter.to_string(),
        swapper_id,
        router: format!("{:?}", quote.execution_target),
        registered_approval: format!("{:?}", registered.approvalTarget),
        registered_execution: format!("{:?}", registered.executionTarget),
        module: format!("{:?}", cfg.module),
        calldata: set_targets_calldata(quote, swapper_id),
    }
}

/// Process-wide uniquifier for queued-item ids (pending confirmations, mandate proposals).
pub(crate) fn next_id_nonce() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

/// The policy block attached when the sim itself failed: verdict sim_failed, decoded on-chain
/// error, no policy language.
pub(crate) fn sim_failed_policy_block(
    err: Option<&crate::writes::DecodedError>,
) -> serde_json::Value {
    serde_json::json!({
        "verdict": "sim_failed",
        "explanation": "the simulation itself failed on-chain; policy was NOT evaluated (policy verdicts only describe policy decisions on successful sims)",
        "onchain_error": err.map(|e| serde_json::to_value(e).unwrap_or_default()),
        "remediation": err.and_then(|e| e.remediation.clone()),
    })
}

/// The bridge settlement caveat: a bridge sim proves the source send only and cannot observe
/// destination arrival. Attached to the policy block for every `CallSpec::Bridge`, on both the
/// success path and the sim_failed path.
pub(crate) fn bridge_settlement_note(settings: &Settings, call: &CallSpec) -> serde_json::Value {
    // The note names the watcher (which contract, on which chain) so the claim can be checked.
    let tracked_by = match call {
        CallSpec::Bridge { order }
            if crate::bridges::BridgeKind::from_id(order.bridge_id)
                == Some(crate::bridges::BridgeKind::AcrossV4) =>
        {
            crate::bridges::across_spoke_pool(settings, &order.dest_chain)
                .ok()
                .map(|spoke| {
                    format!(
                        "the Across SpokePool {spoke:?} on {} (FilledRelay for this depositId)",
                        order.dest_chain
                    )
                })
        }
        _ => None,
    };
    serde_json::json!({
        "status": "not_confirmed_by_sim",
        "note": "the simulation validates the SOURCE send (sendOutBridgeTransfer + minOutputAmount floor) only — it cannot observe destination arrival; settlement is tracked separately against destination on-chain events",
        "tracked_by": tracked_by,
    })
}

pub(crate) fn sim_failed_error(err: Option<&crate::writes::DecodedError>) -> Error {
    match err {
        Some(d) => Error::SimFailed {
            code: d.code.clone(),
            explanation: d.explanation.clone(),
            remediation: d.remediation.clone(),
            // `details` carries the failed preflight's hash, gas limit, receipt and terminal trace frame;
            // it is kept here.
            details: d.details.clone(),
        },
        None => Error::SimFailed {
            code: "unknown".into(),
            explanation: "the simulation failed without revert data".into(),
            remediation: None,
            details: None,
        },
    }
}

fn refusal_from(
    (declared, label, leg): &FailedStepFacts,
    err: &crate::writes::DecodedError,
) -> Option<crate::refusals::Refusal> {
    crate::refusals::for_onchain_error(&err.code, label.as_deref(), *leg)
        .or_else(|| crate::refusals::for_failed_step(err, declared, label.as_deref(), *leg))
}

/// A failed simulation's error, explained once. A failed batch step's technical details say what
/// the failing contract returned (`crate::step_reason::annotate`), read against the errors its
/// governing package declares; the return is the plain-words refusal, from the same single
/// lookup of the package facts.
pub(crate) fn explain_failed_step(
    ctx: &PipelineCtx,
    machine: &str,
    call: &CallSpec,
    err: Option<&mut crate::writes::DecodedError>,
) -> Option<crate::refusals::Refusal> {
    let err = err?;
    let facts = failed_step_facts(ctx, machine, call);
    if err.code == crate::step_reason::FAILED_STEP_CODE {
        crate::step_reason::annotate(err, &facts.0);
    }
    refusal_from(&facts, err)
}

/// [`explain_failed_step`], then, when the module refused on one of its limits (wait, loss,
/// minimum return), the refusal that states the user's real values, read now. A minimum-return
/// refusal also names the error's code (`limit_refusal::name_the_limit`).
pub(crate) async fn explain_failed_step_with_limits(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    call: &CallSpec,
    mut err: Option<&mut crate::writes::DecodedError>,
) -> Option<crate::refusals::Refusal> {
    let plain = explain_failed_step(ctx, machine, call, err.as_deref_mut());
    let refusal = limit_refusal::limit_refusal(ctx, machine, cfg, call, err.as_deref())
        .await
        .or(plain);
    if let Some(err) = err {
        limit_refusal::name_the_limit(err, refusal.as_ref());
    }
    refusal
}

/// The governing package's declared errors, its curator's label and the
/// action's leg ([`failed_step_facts`]).
type FailedStepFacts = (
    Vec<makinax::ext::DeclaredError>,
    Option<String>,
    crate::refusals::Leg,
);

/// The errors the governing package declares (pinned installs only), the governing curator's
/// label, and the leg of the action.
fn failed_step_facts(ctx: &PipelineCtx, machine: &str, call: &CallSpec) -> FailedStepFacts {
    use crate::instructions::direction::{Direction, declared_direction, name_rule_direction};
    use crate::refusals::Leg;
    let mut declared = Vec::new();
    let (label, leg) = match call {
        CallSpec::ManagePosition { mgmt_action, .. } => {
            let position_id = ctx
                .lib(machine)
                .ok()
                .and_then(|lib| lib.get(mgmt_action).ok())
                .map(|a| a.instruction.position_id.to_string());
            let label = position_id.as_deref().and_then(|pid| {
                let chain_id = crate::chain::chain_id_for(&ctx.cfg(machine).ok()?.chain)?;
                let installed =
                    crate::packages::registry::PackageRegistry::new(ctx.settings.registry_dir())
                        .list(machine)
                        .unwrap_or_default();
                let guard = ctx.provenance.read().ok()?;
                let governors = guard.get(machine)?.governors_of(pid);
                declared = crate::packages::declared_errors(
                    &installed,
                    &ctx.settings.packages.trusted_curators,
                    governors,
                    chain_id,
                );
                crate::pending_collect::curator_label(&installed, governors, chain_id, pid)
                    .map(str::to_string)
            });
            let direction = if starts_declared_exit(ctx, machine, call) {
                Some(Direction::Decrease)
            } else {
                manifest_direction(ctx, machine, position_id.as_deref(), call)
                    .or_else(|| declared_direction(mgmt_action))
                    .or_else(|| name_rule_direction(mgmt_action))
            };
            let leg = match direction {
                Some(Direction::Decrease) => Leg::Out,
                Some(Direction::Increase) => Leg::In,
                _ => Leg::Other,
            };
            (label, leg)
        }
        _ => (None, Leg::Other),
    };
    (declared, label, leg)
}

/// Execute's own fork run failed after the simulation had passed, so something changed in
/// between (for a swap, the price). Plain words go with the typed error as `details.in_words`,
/// which the execute payload lifts to `in_words` and its message.
pub(crate) fn execute_time_failure(call: &CallSpec, err: Error) -> Error {
    let Error::SimFailed {
        code,
        explanation,
        remediation,
        details,
    } = err
    else {
        return err;
    };
    let mut d = details.unwrap_or_else(|| serde_json::json!({}));
    let refusal = d
        .pointer("/refusal/status_for_the_user")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let words = match (refusal, call) {
        (Some(why), _) => format!("{EXECUTE_TIME_FAILED}\n{why}"),
        (None, CallSpec::Swap { .. }) => EXECUTE_TIME_PRICE_MOVED.to_string(),
        (None, _) => format!("{EXECUTE_TIME_FAILED} Simulate again to see why."),
    };
    if let Some(obj) = d.as_object_mut() {
        obj.insert("in_words".into(), serde_json::json!(words));
    }
    Error::SimFailed {
        code,
        explanation,
        remediation,
        details: Some(d),
    }
}

/// The verdict when execute's own run fails after a passing simulation.
pub(crate) const EXECUTE_TIME_FAILED: &str =
    "Won't go through: it failed when Orbit tried it again just before sending. Nothing was sent.";

/// The same for a swap with no other reason: prices move.
pub(crate) const EXECUTE_TIME_PRICE_MOVED: &str = "Won't go through: the price moved since the simulation, so the trade failed when Orbit tried it again just before sending. Nothing was sent. Get a fresh quote and try again.";

/// Carries a worded refusal on the typed execute error, beside the failed simulation's evidence
/// (`map_exec_error_payload` lifts it to `refusal`).
pub(crate) fn with_refusal(err: Error, refusal: Option<crate::refusals::Refusal>) -> Error {
    match (err, refusal) {
        (
            Error::SimFailed {
                code,
                explanation,
                remediation,
                details,
            },
            Some(r),
        ) => {
            let mut d = details.unwrap_or_else(|| serde_json::json!({}));
            if let Some(obj) = d.as_object_mut() {
                obj.insert(
                    "refusal".into(),
                    serde_json::to_value(r).unwrap_or_default(),
                );
            }
            Error::SimFailed {
                code,
                explanation,
                remediation,
                details: Some(d),
            }
        }
        (err, _) => err,
    }
}

/// On-chain swap constraints, merged into the sim policy block for swap calls so agents can
/// reason about them before executing.
async fn swap_constraints(ctx: &PipelineCtx, cfg: &MachineConfig) -> Option<serde_json::Value> {
    let provider = ctx.providers.get(&cfg.chain).ok()?;
    let module = IMakinaXModule::new(cfg.module, provider);
    let max_loss = module.maxSwapLossBps().call().await.ok()?;
    let fee_rate = module.swapFeeRate().call().await.ok();
    let cooldown = module.instrCooldownDuration().call().await.ok();
    let orbit_provider = module
        .call_builder(&IMakinaXModule::providerCall {})
        .call()
        .await
        .ok()
        .is_some_and(|read| {
            crate::chain::module_factory::ORBIT_PROVIDERS
                .iter()
                .any(|(_, addr)| *addr == read)
        });
    let fee_pct = fee_rate.map(|f| u128::try_from(f).unwrap_or(u128::MAX) as f64 / 1e16);
    let mut out = serde_json::json!({
        "max_swap_loss_bps": u64::try_from(max_loss).unwrap_or(u64::MAX),
        // 1e18 = 100%; charged on output at the module before forwarding to the Safe.
        "swap_fee_rate_pct": fee_pct,
        "fee_on_output": true,
        "instr_cooldown_s": cooldown.map(|c| u64::try_from(c).unwrap_or(u64::MAX)),
    });
    if let Some(obj) = out.as_object_mut() {
        if fee_pct.is_some_and(|p| p > 0.0) {
            obj.insert("fee_on_top_of_loss_limit".into(), true.into());
        }
        if let Some(note) = swap_fee_note(fee_pct, orbit_provider) {
            obj.insert("swap_fee_note".into(), note.into());
        }
    }
    Some(out)
}

/// The owner-facing words about the swap fee. Silent at a zero rate; an unreadable rate is said
/// to be unreadable, never shown as 0. The subscription clause appears only when the module's
/// provider is Orbit's (an unreadable provider counts as not Orbit's); with a fee above zero it
/// is followed by [`SWAP_FEE_FOLLOWS_PLAN`].
pub(crate) fn swap_fee_note(fee_pct: Option<f64>, orbit_provider: bool) -> Option<String> {
    let clause = if orbit_provider {
        "; an Orbit subscription lowers it (ask your agent for the plans)"
    } else {
        ""
    };
    match fee_pct {
        None => Some(format!("The swap fee could not be read right now{clause}.")),
        Some(p) if p > 0.0 => {
            let shown = format!("{p:.4}");
            let shown = shown.trim_end_matches('0').trim_end_matches('.');
            let follows = if orbit_provider {
                format!(" {SWAP_FEE_FOLLOWS_PLAN}")
            } else {
                String::new()
            };
            Some(format!(
                "Each swap through this wallet pays a {shown}% fee on top of the swap-loss limit you set{clause}.{follows}"
            ))
        }
        _ => None,
    }
}

/// Said after the fee on a wallet whose fee follows the Orbit plan: the fee shown is the one read
/// from the network now, and the plan's fee can arrive a little after setup or a plan change.
pub(crate) const SWAP_FEE_FOLLOWS_PLAN: &str = "This is the fee right now, read from the network. Right after setup or a plan change, your plan's fee applies shortly; the preview always shows the fee the next swap pays.";

/// Every governed safe's latest portfolio doc, served from the snapshot cache.
///
/// The row read is bound in its own block: the braces end the guard's life before the doc is
/// built, because `doc_from_snapshot` locks the same non-reentrant `std::sync::Mutex` again.
fn governed_docs(
    store: &std::sync::Mutex<crate::indexer::IndexerStore>,
    settings: &Settings,
    safes: &[String],
) -> Vec<crate::portfolio::PortfolioDoc> {
    let mut docs = Vec::new();
    for safe in safes {
        let row = { store.lock().unwrap().latest_snapshot(safe) };
        if let Ok(Some(row)) = row {
            let chain = settings
                .machines
                .get(safe)
                .map(|m| m.chain.clone())
                .unwrap_or_default();
            docs.push(crate::portfolio::doc_from_snapshot(
                &row,
                &chain,
                chrono::Utc::now().timestamp(),
                settings.mcp.poll_interval_s,
                &[],
                store,
            ));
        }
    }
    docs
}

/// Allocation is a chain limit, so its numerator includes every governed Safe
/// on that chain. A missing member is unknown, never a smaller allocation.
fn governed_chain_nav(
    docs: &[crate::portfolio::PortfolioDoc],
    settings: &Settings,
    safes: &[String],
    chain: &str,
    store: &std::sync::Mutex<crate::indexer::IndexerStore>,
) -> Option<crate::portfolio::Signed> {
    use crate::policy::overlay_scope::canonical_chain;
    use crate::portfolio::{Signed, exposure::GLOBAL_SCALE};
    let id = canonical_chain(chain).ok()?.1;
    let mut total = Signed::ZERO;
    let mut found = false;
    let mut seen = std::collections::BTreeSet::new();
    let currency = docs.first()?.nav.currency.as_str();
    if docs.iter().any(|d| d.nav.currency != currency) {
        return None;
    }
    for name in safes {
        let cfg = settings.machines.get(name)?;
        if canonical_chain(&cfg.chain).ok()?.1 != id {
            continue;
        }
        if !seen.insert(cfg.safe) {
            continue;
        }
        let doc = docs
            .iter()
            .filter(|d| {
                settings.machines.get(&d.machine).is_some_and(|m| {
                    m.safe == cfg.safe && canonical_chain(&m.chain).ok().map(|c| c.1) == Some(id)
                })
            })
            .max_by_key(|d| d.block)?;
        if canonical_chain(&doc.chain).ok()?.1 != id {
            return None;
        }
        if doc.data_age_seconds < 0
            || crate::policy::g1_runtime::is_stale_for_global(
                doc.data_age_seconds,
                settings.mcp.poll_interval_s,
            )
            || doc.nav.decimals.is_none_or(|d| d > GLOBAL_SCALE)
        {
            return None;
        }
        // A transfer that landed on (or left) this Safe after its saved reading is not in that reading:
        // the chain's figure is unknown until re-read. An ops-table check, no live read.
        // `reading_misses_a_transfer` isn't needed: what it adds is either already unknown above (settled
        // without a stored value) or still in the balances, which makes a share larger, never smaller.
        let read_at = chrono::DateTime::parse_from_rfc3339(&doc.as_of)
            .ok()?
            .timestamp();
        if crate::portfolio::transfer_landed_since(store, &doc.machine, &doc.chain, read_at) {
            return None;
        }
        let value = Signed::parse_humanized(&doc.nav.amount, GLOBAL_SCALE).ok()?;
        total = if total.is_negative() == value.is_negative() {
            let abs = total.abs().checked_add(value.abs())?;
            if total.is_negative() {
                Signed::debt(abs)
            } else {
                Signed::credit(abs)
            }
        } else {
            total + value
        };
        found = true;
    }
    // Value in transit to this chain counts here from the moment it is sent (the upper bound for
    // an allocation numerator). An inbound transfer that cannot be valued makes the allocation
    // unknown, never smaller. A governed Safe without a reading hides the transfers it is sending.
    for name in safes {
        let cfg = settings.machines.get(name)?;
        let cfg_id = canonical_chain(&cfg.chain).ok()?.1;
        if !docs.iter().any(|d| {
            settings.machines.get(&d.machine).is_some_and(|m| {
                m.safe == cfg.safe && canonical_chain(&m.chain).ok().map(|c| c.1) == Some(cfg_id)
            })
        }) {
            return None;
        }
    }
    for doc in docs {
        if canonical_chain(&doc.chain).ok().map(|c| c.1) == Some(id) {
            continue;
        }
        for b in doc
            .bridges_in_flight
            .iter()
            .filter(|b| b.dest_chain_id == id)
        {
            // Arrived, and counted by the Safe that received it: adding it again would refuse too
            // early. If that Safe's figure above is from before the arrival, it still belongs here.
            if let Some(there) = &b.counted_there {
                let safe = settings.machines.get(&there.machine).map(|m| m.safe);
                let read_at = docs
                    .iter()
                    .filter(|d| canonical_chain(&d.chain).ok().map(|c| c.1) == Some(id))
                    .filter(|d| settings.machines.get(&d.machine).map(|m| m.safe) == safe)
                    .map(|d| d.block)
                    .max();
                if read_at.is_some_and(|block| block < there.block) {
                    let value = there.value.humanize(doc.nav.decimals?);
                    total = total + Signed::parse_humanized(&value, GLOBAL_SCALE).ok()?;
                    found = true;
                }
                continue;
            }
            let (Some(v), Some(d), Some(true)) =
                (b.value_raw, doc.nav.decimals, b.valuation_complete)
            else {
                return None;
            };
            // A zero credit on a transfer that carries an amount (no send proof yet, or sent after the
            // sender's reading) is not its value here.
            if v.is_zero() && !b.amount_raw.parse::<U256>().ok()?.is_zero() {
                return None;
            }
            total = total + Signed::parse_humanized(&v.humanize(d), GLOBAL_SCALE).ok()?;
            found = true;
        }
    }
    found.then_some(total)
}

fn unique_governed_docs(
    docs: Vec<crate::portfolio::PortfolioDoc>,
    settings: &Settings,
) -> Vec<crate::portfolio::PortfolioDoc> {
    let mut unique = std::collections::BTreeMap::new();
    for mut doc in docs {
        let Some(cfg) = settings.machines.get(&doc.machine) else {
            continue;
        };
        let Ok((chain, id)) = crate::policy::overlay_scope::canonical_chain(&cfg.chain) else {
            continue;
        };
        doc.chain = chain.clone();
        for group in &mut doc.exposure_groups {
            group.chain = chain.clone();
        }
        let entry = unique.entry((id, cfg.safe)).or_insert_with(|| doc.clone());
        if doc.block > entry.block {
            *entry = doc;
        }
    }
    unique.into_values().collect()
}

/// A Hyperliquid account read that every endpoint failed node-side on both passes is a read
/// miss (`core_read.unavailable`, `check_unavailable`, retry), not the account's limits.
pub(crate) fn core_read_exposure_denial(
    gap: &core_perp::ExposureGap,
) -> (
    Option<crate::policy::global_eval::Denial>,
    Vec<String>,
    Option<crate::policy::g1_runtime::GlobalProvenance>,
) {
    let denial = reference_unavailable::core_read_denial(&gap.detail);
    let rule = denial.rule.clone();
    (Some(denial), vec![rule], None)
}

/// The refusal for a perp increase whose Hyperliquid account could not be counted: the cause's
/// plain sentence and remedy, the cause as a token. A cause that is a pinned read the provider's
/// nodes couldn't serve goes to [`core_read_exposure_denial`] instead.
fn core_exposure_denial(
    explanation: &str,
    remedy: &str,
    cause: &str,
) -> (
    Option<crate::policy::global_eval::Denial>,
    Vec<String>,
    Option<crate::policy::g1_runtime::GlobalProvenance>,
) {
    let rule = "global.core_exposure.unverifiable";
    (
        Some(crate::policy::global_eval::Denial {
            rule: rule.into(),
            explanation: explanation.into(),
            remediation: Some(remedy.into()),
        }),
        vec![rule.into(), format!("global.core_exposure.cause:{cause}")],
        None,
    )
}

/// A stale Safe the total had to leave out is named with why its last read failed, when this
/// process knows (plain words, no endpoint).
fn with_stale_reasons(
    basis: crate::policy::global_eval::NavBasis,
) -> crate::policy::global_eval::NavBasis {
    match basis {
        crate::policy::global_eval::NavBasis::Unconfirmed { mut stale } => {
            for s in &mut stale {
                s.why = crate::portfolio::last_refresh_failure(&s.safe);
            }
            crate::policy::global_eval::NavBasis::Unconfirmed { stale }
        }
        other => other,
    }
}

/// The refusal for a Safe signed before it existed whose module counts value in another
/// currency than the limits were signed in; `None` for every other Safe.
async fn predicted_currency_refusal(
    ctx: &PipelineCtx,
    g1: &crate::policy::global::GlobalMandate,
    machine: &str,
    cfg: &MachineConfig,
) -> Option<String> {
    let predicted = g1
        .overlay_scope
        .as_ref()
        .and_then(|s| s.safes.get(machine))
        .is_some_and(|b| b.predicted);
    if !predicted {
        return None;
    }
    // Read on Orbit's reference connection (never the agent's), and compared exactly with what was
    // signed; unreadable is not covered. A failed read says try again; a read that differs from
    // the record says sign again.
    let read = crate::onboard::setup_approval::reference_denomination(&cfg.chain, cfg.module).await;
    crate::onboard::setup_approval::predicted_currency_words(read.as_deref().ok(), |d| {
        crate::onboard::setup_approval::currency_covers(&ctx.settings.state_dir(), g1, d)
    })
    .map(str::to_string)
}

/// Gather the global denominator and run the G1 caps for one action.
///
/// Adds no chain reads: everything comes from the poller's existing snapshots plus the ops
/// table. A snapshot past its bound is what `NavBasis::Degraded` is for: old data yields a
/// tighter denominator, not a blocking re-read.
async fn global_gate(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    g1: &crate::policy::global::GlobalMandate,
    gathered: &GatheredFacts,
    is_increase: bool,
    // A practice action reads its own fork unconfirmed.
    dev: bool,
) -> (
    Option<crate::policy::global_eval::Denial>,
    Vec<String>,
    Option<crate::policy::g1_runtime::GlobalProvenance>,
) {
    // Set when the other Safes' HyperCore count went ahead with reads no reference confirmed.
    let mut other_safes_unconfirmed = false;
    if is_increase
        && let Err(reason) = crate::policy::overlay_scope::validate_settings(g1, &ctx.settings)
    {
        return (
            Some(crate::policy::global_eval::Denial {
                rule: crate::policy::overlay_scope::RULE.into(),
                explanation: reason,
                remediation: Some("review a corrective chain-scoped proposal and re-sign".into()),
            }),
            vec![crate::policy::overlay_scope::RULE.into()],
            None,
        );
    }
    // The fleet snapshot omits the Hyperliquid account. A perp increase adds it, read at the
    // order's pinned block (`core_exposure`); when that could not be established, the caps that
    // divide by total value refuse rather than reuse the EVM-only denominator.
    // `max_group_leverage` is not one of them: Core orders answer to `max_perp_leverage` (or, when
    // unset, to `max_group_leverage` as the perp limit), which refuses on its own when Core equity
    // is unverified.
    let core = match &gathered.core_exposure {
        Some(Ok(e)) if is_increase && gathered.is_core_order => Some(e),
        _ => None,
    };
    if is_increase
        && let Some(reason) = gathered.nav_unavailable_reason
        && core.is_none()
    {
        let overlay = crate::policy::overlay_scope::resolve(g1, &cfg.chain)
            .ok()
            .flatten();
        let caps = &g1.global.caps;
        let needs_core_exposure = caps.max_position_concentration_pct.is_some()
            || caps.max_protocol_concentration_pct.is_some()
            || overlay.is_some_and(|o| {
                o.max_position_concentration_pct.is_some()
                    || o.max_protocol_concentration_pct.is_some()
                    || o.max_nav_allocation_pct.is_some()
            });
        if needs_core_exposure {
            // The owner reads the cause's own sentence and remedy; the measured detail goes to the log and
            // the cause to the rules.
            let gap = match &gathered.core_exposure {
                Some(Err(gap)) => Some(gap),
                _ => None,
            };
            if let Some(gap) = gap {
                if gap.node_side {
                    return core_read_exposure_denial(gap);
                }
                tracing::info!(cause = gap.gap.code(), detail = %crate::redact::no_urls(&gap.detail), "perp increase: Hyperliquid account not counted");
            }
            return core_exposure_denial(
                reason,
                gap.map_or("try again shortly", |g| g.gap.remedy()),
                gap.map_or("unreadable", |g| g.gap.code()),
            );
        }
    }
    // Only a borrow under a signed borrowing limit needs a reading newer than the Safe's last
    // send. A practice run sends nothing from the Safe.
    let judges_borrow =
        is_increase && gathered.is_debt_position && g1.global.caps.max_group_leverage.is_some();
    if judges_borrow && !dev {
        crate::heap_future::on_heap(|| {
            borrow_limit::bring_up_to_date(ctx, machine, || borrow_limit::read_again(ctx, machine))
        })
        .await;
    }
    // Every governed safe's latest doc, served from cache. The acting machine's snapshot is
    // refreshed inline at the tool boundary (`ensure_nav_fresh`); a live fleet-wide sweep here
    // would sit on every action's hot path.
    let docs = unique_governed_docs(
        governed_docs(&ctx.indexer, &ctx.settings, &g1.mandate.safes),
        &ctx.settings,
    );
    // A governed Safe with no reading at all is missing from both the denominator and every
    // numerator, so the total is unknown, not a smaller one. The caps that divide by it deny
    // increases; exits return early above. When every such Safe runs here, it can be named and
    // read: `unread` lists them; a Safe not run here leaves it `None` (the existing words).
    let missing: Vec<&String> = g1
        .mandate
        .safes
        .iter()
        .filter(|name| {
            ctx.settings.machines.get(*name).is_none_or(|cfg| {
                let id = crate::policy::overlay_scope::canonical_chain(&cfg.chain)
                    .ok()
                    .map(|c| c.1);
                !docs.iter().any(|d| {
                    ctx.settings.machines.get(&d.machine).is_some_and(|m| {
                        m.safe == cfg.safe
                            && crate::policy::overlay_scope::canonical_chain(&m.chain)
                                .ok()
                                .map(|c| c.1)
                                == id
                    })
                })
            })
        })
        .collect();
    let missing_reading = !missing.is_empty();
    let unread: Option<Vec<crate::policy::global_eval::UnreadSafe>> = missing
        .iter()
        .map(|name| {
            ctx.settings
                .machines
                .get(*name)
                .map(|m| crate::policy::global_eval::UnreadSafe {
                    safe: (*name).clone(),
                    chain: m.chain.clone(),
                })
        })
        .collect::<Option<Vec<_>>>()
        .filter(|u| !u.is_empty());
    // Saying "Orbit is reading it now" makes it so: the reading runs in the background, on the
    // activation budget, whatever waits for it. A practice run's ledger is not the live one, so
    // there the write path's own self-heal (`ensure_nav_fresh`, on the live ledger) started it.
    let refuse_unread = |denial: crate::policy::global_eval::Denial| {
        if !dev && let Some(u) = &unread {
            let names: Vec<String> = u.iter().map(|s| s.safe.clone()).collect();
            drop(crate::owner::first_reading::start(ctx, &names));
        }
        (Some(denial.clone()), vec![denial.rule], None)
    };
    if docs.is_empty() {
        if is_increase
            && crate::policy::overlay_scope::resolve(g1, &cfg.chain)
                .ok()
                .flatten()
                .is_some_and(|o| o.max_nav_allocation_pct.is_some())
        {
            if let Some(u) = &unread {
                return refuse_unread(crate::policy::global_eval::nav_unread_safe(
                    &format!(
                        "chains.max_nav_allocation_pct.{}",
                        crate::policy::global_eval::NAV_UNREAD_SAFE
                    ),
                    u,
                ));
            }
            let denial = crate::policy::global_eval::allocation_unverifiable();
            return (Some(denial.clone()), vec![denial.rule], None);
        }
        // A concentration cap divides by global NAV, which is unknown with no snapshot at all:
        // refused for increases, never skipped.
        let caps = &g1.global.caps;
        let overlay = crate::policy::overlay_scope::resolve(g1, &cfg.chain)
            .ok()
            .flatten();
        if is_increase
            && (caps.max_position_concentration_pct.is_some()
                || caps.max_protocol_concentration_pct.is_some()
                || overlay.is_some_and(|o| {
                    o.max_position_concentration_pct.is_some()
                        || o.max_protocol_concentration_pct.is_some()
                }))
        {
            if let Some(u) = &unread {
                return refuse_unread(crate::policy::global_eval::nav_unread_safe(
                    &format!(
                        "global.caps.concentration.{}",
                        crate::policy::global_eval::NAV_UNREAD_SAFE
                    ),
                    u,
                ));
            }
            let denial = crate::policy::global_eval::concentration_unverifiable_no_snapshot();
            return (Some(denial.clone()), vec![denial.rule], None);
        }
        if judges_borrow {
            let denial = crate::policy::global_eval::borrow_unverifiable();
            return (Some(denial.clone()), vec![denial.rule], None);
        }
        // Missing NAV is unknown, not "no global limit": a global-NAV cap is unevaluated here (the
        // fleet has no snapshot yet), not satisfied. Per-chain caps still applied above.
        return (
            None,
            vec!["global.nav.unevaluated_no_snapshot".into()],
            None,
        );
    }

    let inputs: Vec<crate::portfolio::exposure::SafeInput<'_>> = docs
        .iter()
        .map(|d| crate::portfolio::exposure::SafeInput {
            safe: &d.machine,
            chain: &d.chain,
            chain_id: crate::chain::chain_id_for(&d.chain),
            nav: &d.nav.amount,
            currency: &d.nav.currency,
            decimals: d.nav.decimals,
            block: d.block,
            data_age_seconds: d.data_age_seconds,
            groups: &d.exposure_groups,
            in_flight: &d.bridges_in_flight,
        })
        .collect();
    // `None`: this roll-up is arithmetic (the denominator the global caps divide by) and is never
    // serialized to an operator. Only the one in `get_portfolio` is a surface.
    let roll_up = crate::portfolio::exposure::roll_up(&inputs, None);
    let (nav, basis, mut provenance) = crate::policy::g1_runtime::gather_denominator(
        &docs,
        &roll_up,
        ctx.settings.mcp.poll_interval_s,
    );
    let basis = with_stale_reasons(basis);
    // Known but for the Safes never read: then they are the only cause of the unknown total.
    let known_but_for_unread = missing_reading && nav.is_some();
    let nav = if missing_reading { None } else { nav };

    // Every other governed Safe on HyperEVM has its Hyperliquid account counted, read at the
    // order's pinned block: its value joins the total, its posted margin the protocol. Leverage
    // stays per account. Read only when a concentration limit divides by the total; anything not
    // established refuses in its cause's own words.
    let others_counted = match core {
        Some(e) => {
            let overlay = crate::policy::overlay_scope::resolve(g1, &cfg.chain)
                .ok()
                .flatten();
            let caps = &g1.global.caps;
            let concentration_capped = caps.max_protocol_concentration_pct.is_some()
                || caps.max_position_concentration_pct.is_some()
                || overlay.is_some_and(|o| {
                    o.max_protocol_concentration_pct.is_some()
                        || o.max_position_concentration_pct.is_some()
                });
            let mut addresses: Vec<Address> = g1
                .mandate
                .safes
                .iter()
                .filter_map(|name| ctx.settings.machines.get(name))
                .filter(|m| crate::chain::chain_id_for(&m.chain) == Some(999) && m.safe != cfg.safe)
                .map(|m| m.safe)
                .collect();
            addresses.sort();
            addresses.dedup();
            if !concentration_capped || addresses.is_empty() {
                None
            } else {
                let provider = ctx.providers.get(&cfg.chain).ok();
                // Receipt blocks persisted to the ledger come from a reference connection only.
                let receipt_reference =
                    crate::onboard::reference_rpc::reference_provider(&cfg.chain).await;
                let mut others = Vec::new();
                for safe in addresses {
                    // Every machine name for this Safe on HyperEVM: its ledger rows, and the snapshot the total counts for it.
                    let names: Vec<&String> = ctx
                        .settings
                        .machines
                        .iter()
                        .filter(|(_, m)| {
                            m.safe == safe && crate::chain::chain_id_for(&m.chain) == Some(999)
                        })
                        .map(|(name, _)| name)
                        .collect();
                    let snapshot_block = docs
                        .iter()
                        .find(|d| names.iter().any(|n| **n == d.machine))
                        .map(|d| d.block);
                    let mut rows = Ok(Vec::new());
                    for name in &names {
                        let read =
                            ctx.indexer
                                .lock()
                                .unwrap()
                                .executions(Some(name), i64::MIN, u32::MAX);
                        rows = match (rows, read) {
                            (Ok(mut all), Ok(more)) => {
                                all.extend(more);
                                Ok(all)
                            }
                            (Err(e), _) => Err(e),
                            (_, Err(e)) => Err(e.to_string()),
                        };
                    }
                    let rows = match (rows, receipt_reference.as_ref()) {
                        (Ok(rows), Some(provider)) => Ok(core_perp::fill_receipt_blocks(
                            rows,
                            |hash| async move {
                                let hash = hash.parse::<alloy::primitives::B256>().ok()?;
                                alloy::providers::Provider::get_transaction_receipt(provider, hash)
                                    .await
                                    .ok()
                                    .flatten()?
                                    .block_number
                            },
                            |key, block| {
                                let _ = ctx.indexer.lock().unwrap().set_execution_block(key, block);
                            },
                        )
                        .await),
                        (rows, _) => rows,
                    };
                    let mut sorted = names.clone();
                    sorted.sort();
                    others.push(core_perp::OtherSafe {
                        name: sorted.first().map(|n| n.to_string()).unwrap_or_default(),
                        safe,
                        snapshot_block,
                        rows,
                    });
                }
                let counted = match provider {
                    Some(provider) => {
                        let state_dir = ctx.settings.state_dir();
                        let pinned = crate::reads::pinned_call::PinnedEndpoints {
                            primary: provider,
                            urls: ctx.providers.endpoints(&cfg.chain).unwrap_or(&[]),
                            cooldown_dir: Some(&state_dir),
                        };
                        // The other Safes' Core accounts are read at the same block and, for a live action, confirmed
                        // read by read on a reference.
                        if dev {
                            core_perp::count_other_safes(&pinned, others, e).await
                        } else {
                            // This count has its own confirming scope, so whether its reads went ahead unconfirmed is
                            // carried out to the result.
                            let (counted, noted) =
                                crate::reads::pinned_call::confirming_noted(async {
                                    // At this order's own pinned block and hash only.
                                    let confirmed = match e.block_hash {
                                        Some(hash) => {
                                            crate::onboard::reference_rpc::confirm_pinned(
                                                provider, &cfg.chain, e.block, hash,
                                            )
                                            .await
                                        }
                                        None => {
                                            Err(crate::onboard::reference_rpc::unpinned_block())
                                        }
                                    };
                                    match confirmed {
                                        Ok(r) => {
                                            // No reference to confirm it: the reads are unconfirmed.
                                            match r {
                                                Some(r) => {
                                                    crate::reads::pinned_call::confirm_with(r)
                                                }
                                                None => {
                                                    crate::reads::pinned_call::confirm_unavailable()
                                                }
                                            }
                                            core_perp::count_other_safes(&pinned, others, e).await
                                        }
                                        Err(why) => Err(core_perp::ExposureGap::new(
                                            core_perp::Gap::Unreadable,
                                            why,
                                        )),
                                    }
                                })
                                .await;
                            other_safes_unconfirmed |= noted.unconfirmed;
                            counted
                        }
                    }
                    None => Err(core_perp::ExposureGap::new(
                        core_perp::Gap::Unreadable,
                        "HyperEVM provider unavailable",
                    )),
                };
                match counted {
                    Ok(counted) => Some(counted),
                    Err(gap) if gap.node_side => return core_read_exposure_denial(&gap),
                    Err(gap) => {
                        tracing::info!(cause = gap.gap.code(), detail = %crate::redact::no_urls(&gap.detail), "perp increase: another governed Safe not counted");
                        // The sentence names that Safe.
                        return core_exposure_denial(
                            &gap.owner_sentence(),
                            &gap.owner_remedy(),
                            gap.gap.code(),
                        );
                    }
                }
            }
        }
        None => None,
    };
    let canonical_chain = crate::policy::overlay_scope::canonical_chain(&cfg.chain)
        .map(|c| c.0)
        .unwrap_or_else(|_| cfg.chain.clone());

    // The Hyperliquid account joins the denominator and, by its posted margin, the position and its
    // protocol. It never joins the chain's own share (`chain_nav`). A figure that cannot be put on
    // the global basis leaves the total unknown, never smaller. The other governed Safes' accounts
    // join the same two figures.
    let core_global = core.map(|e| {
        let scale =
            |raw| crate::policy::global_eval::GlobalScaled::from_units(raw, gathered.ccy_decimals);
        let others = others_counted.clone().unwrap_or_default();
        (
            e.account_value
                .checked_add(others.account_value)
                .and_then(scale),
            scale(e.position_margin_after),
            e.account_margin_after
                .checked_add(others.margin)
                .and_then(scale),
            e.protocol.as_str(),
        )
    });
    let core_counted = matches!(core_global, None | Some((Some(_), Some(_), Some(_), _)));
    let nav = match core_global {
        None => nav,
        Some((Some(value), Some(_), Some(_), _)) => nav.map(|n| n + value.get()),
        Some(_) => None,
    };
    let basis = match &unread {
        Some(u) if known_but_for_unread && core_counted => {
            crate::policy::global_eval::NavBasis::Unread { unread: u.clone() }
        }
        _ => basis,
    };

    // A borrow is judged by what it leaves behind in this Safe.
    let own = docs.iter().find(|d| {
        ctx.settings.machines.get(&d.machine).is_some_and(|m| {
            m.safe == cfg.safe
                && crate::policy::overlay_scope::canonical_chain(&m.chain)
                    .is_ok_and(|c| c.0 == canonical_chain)
        })
    });
    if judges_borrow
        && !dev
        && !own.is_some_and(|d| {
            chrono::DateTime::parse_from_rfc3339(&d.as_of)
                .is_ok_and(|t| borrow_limit::is_current(ctx, &d.machine, d.block, t.timestamp()))
        })
    {
        let denial = crate::policy::global_eval::borrow_unverifiable();
        return (Some(denial.clone()), vec![denial.rule], None);
    }
    let after_borrow =
        borrow_limit::group_after(own, ctx.lib(machine).ok(), &canonical_chain, gathered);
    let borrows_at = after_borrow.as_ref().map(|g| g.protocol.clone());
    // Deployments across every safe, recomputed per read (never a stored copy). The Core group or
    // the borrow's goes first, so the position's own lookup finds it.
    let deployments: Vec<crate::portfolio::exposure::ExposureGroup> = core_global
        .and_then(|(_, _, margin, protocol)| {
            let margin = margin?.get();
            let zero = crate::portfolio::humanize_u256(
                U256::ZERO,
                crate::portfolio::exposure::GLOBAL_SCALE,
            );
            let amount = margin.humanize(crate::portfolio::exposure::GLOBAL_SCALE);
            Some(crate::portfolio::exposure::ExposureGroup {
                protocol: protocol.to_string(),
                chain: canonical_chain.clone(),
                gross_credit: amount.clone(),
                gross_debt: zero,
                net: amount.clone(),
                net_floored: amount,
                leverage: None,
                members: 1,
                unvalued_members: vec![],
            })
        })
        .into_iter()
        .chain(after_borrow)
        .chain(docs.iter().flat_map(|d| d.exposure_groups.iter().cloned()))
        .collect();
    let chain_nav = governed_chain_nav(
        &docs,
        &ctx.settings,
        &g1.mandate.safes,
        &cfg.chain,
        &ctx.indexer,
    );

    // The position's protocol, from the snapshot rows the accounting already labelled. A perp
    // position has no snapshot row; its rooted action's label is the same source.
    let protocol = match core_global {
        Some((_, _, _, protocol)) => Some(protocol.to_string()),
        None if borrows_at.is_some() => borrows_at,
        None => gathered.position_id.as_deref().and_then(|pid| {
            docs.iter()
                .flat_map(|d| d.positions.iter())
                .find(|p| p.position_id == pid)
                .and_then(|p| p.protocol.clone())
        }),
    };

    let facts = crate::policy::global_eval::GlobalFacts {
        global_nav: nav,
        basis,
        deployments: &deployments,
        chain: &canonical_chain,
        chain_nav,
        protocol: protocol.as_deref(),
        position_id: gathered.position_id.as_deref(),
        is_debt_position: gathered.is_debt_position,
        // Rescale the raw post-action value from the safe's accounting decimals into the global
        // 18-decimal basis the caps divide against. `GlobalScaled` is the only way to build this
        // field. `None` (decimals beyond the basis) falls to the concentration check's
        // unverifiable-and-refuse branch.
        position_after: match core_global {
            Some((_, after, _, _)) => after,
            None => gathered.position_value_after_raw.and_then(|raw| {
                crate::policy::global_eval::GlobalScaled::from_units(raw, gathered.ccy_decimals)
            }),
        },
        is_increase,
        is_core_order: gathered.is_core_order,
        core_spot: core.is_some_and(|e| e.spot),
        perp: gathered.perp.clone(),
    };
    let (denial, rules) = crate::policy::global_eval::evaluate_global(g1, &facts);
    // Words only: what the total this share was compared with leaves out.
    let denial = denial.map(|d| {
        use crate::policy::left_out::{OnItsWay, explain};
        let on_its_way: Vec<OnItsWay> = roll_up
            .nav
            .in_flight_double_count_risk
            .ops
            .iter()
            .filter_map(|op| {
                OnItsWay::from_op(op, |safe| {
                    let doc = docs.iter().find(|doc| doc.machine == safe)?;
                    Some((
                        doc.chain.as_str(),
                        doc.nav.currency.as_str(),
                        doc.nav.decimals?,
                    ))
                })
            })
            .collect();
        // Only a Safe on HyperEVM can have money on Hyperliquid.
        let leaves_out_hyperliquid = !facts.is_core_order
            && !facts.core_spot
            && docs
                .iter()
                .any(|doc| crate::chain::chain_id_for(&doc.chain) == Some(999));
        explain(d, leaves_out_hyperliquid, &on_its_way)
    });
    provenance.other_safes_unconfirmed = other_safes_unconfirmed;
    provenance.position_limit = crate::policy::overlay_scope::resolve(g1, &canonical_chain)
        .ok()
        .and_then(|overlay| crate::policy::global_eval::position_limit(g1, overlay, &facts));
    // A1: "Orbit is reading it again" makes it so, for the stale Safes run here.
    if !dev
        && let crate::policy::global_eval::NavBasis::Degraded { stale_held, .. } = &facts.basis
        && denial.as_ref().is_some_and(|d| {
            d.rule
                .ends_with(&format!(".{}", crate::policy::global_eval::STALE_HOLDER))
        })
    {
        let mut names: Vec<String> = stale_held
            .iter()
            .map(|h| h.safe.safe.clone())
            .filter(|n| ctx.settings.machines.contains_key(n))
            .collect();
        names.sort();
        names.dedup();
        drop(crate::owner::first_reading::start(ctx, &names));
    }
    if !dev
        && let Some(u) = &unread
        && denial.as_ref().is_some_and(|d| {
            d.rule
                .ends_with(&format!(".{}", crate::policy::global_eval::NAV_UNREAD_SAFE))
        })
    {
        let names: Vec<String> = u.iter().map(|s| s.safe.clone()).collect();
        drop(crate::owner::first_reading::start(ctx, &names));
    }
    (denial, rules, Some(provenance))
}

/// How a policy evaluation that ended in an error reads on simulate. A refusal raised while
/// gathering the facts (a quote refusal) is a deny verdict, shaped like `Verdict::Deny`: the
/// rule id in its own field, the plain sentence as the explanation. Any other error keeps its shape.
pub(crate) fn policy_error_value(e: Error) -> serde_json::Value {
    match e {
        Error::PolicyDenied {
            rule,
            explanation,
            remediation,
        } => serde_json::to_value(Verdict::Deny {
            rule,
            explanation,
            remediation,
        })
        .unwrap_or_default(),
        // The sentence stays plain; the measurement and the next step have their own fields.
        Error::CoreTransferRefused {
            ref reason_code,
            ref technical,
            ref next,
            ..
        } => serde_json::json!({
            "error": "policy_evaluation_failed",
            "explanation": e.to_string(),
            "reason_code": reason_code,
            "technical": technical,
            "next": next
                .as_deref()
                .unwrap_or(core_transfer::refusal_next(reason_code).0),
        }),
        e => {
            serde_json::json!({ "error": "policy_evaluation_failed", "explanation": e.to_string() })
        }
    }
}

/// The name of the currency a Safe counts in, as its last reading has it for these decimals.
fn counted_in(ctx: &PipelineCtx, machine: &str, decimals: u8) -> Option<String> {
    let store = ctx.indexer.lock().unwrap();
    let row = store.latest_snapshot(machine).ok().flatten()?;
    (row.nav_decimals == Some(decimals)).then_some(row.nav_currency)
}

/// A figure of the overall limits in a Safe's own decimals, rounded down.
fn in_units(global: U256, decimals: u8) -> Option<U256> {
    let less = crate::portfolio::exposure::GLOBAL_SCALE.checked_sub(decimals)?;
    Some(global / U256::from(10u64).pow(U256::from(less)))
}

/// Fold a G1 global-cap denial into the per-action verdict.
///
/// A global cap (concentration, protocol concentration, group leverage, chain allocation) denies
/// outright. It overrides a per-action `Allow` and a per-action `NeedsReview` alike (under
/// `veto_window` a `NeedsReview` would auto-execute at the deadline), and never overwrites a
/// per-action `Deny`, whose reason names the rule that bound first.
fn apply_global_denial(
    verdict: Verdict,
    denial: Option<crate::policy::global_eval::Denial>,
) -> Verdict {
    match denial {
        None => verdict,
        Some(d) => match verdict {
            // A per-action deny already stopped the action; keep its reason.
            v @ Verdict::Deny { .. } => v,
            // Allow or NeedsReview: the global cap denies.
            _ => Verdict::Deny {
                rule: d.rule,
                explanation: d.explanation,
                remediation: d.remediation,
            },
        },
    }
}

/// Evaluate policy for a built+simulated call. Err(MandateRequired) when no active mandate
/// exists. Audits the verdict with the mandate version.
pub async fn policy_for(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    call: &CallSpec,
    built: &BuiltCall,
    sim: &SimulationResult,
    dev: bool,
) -> Result<PolicyResult> {
    policy_with(ctx, machine, cfg, call, built, sim, dev, None).await
}

/// One step of a move that is only planned: figures of the saved reading in place of a simulation's,
/// and what the steps before it would already have used. Only this module can make one, and nothing
/// that sends takes one.
struct Planned {
    /// Taken by the check.
    facts: Option<GatheredFacts>,
    /// Counted against the daily limit by the steps before, in this Safe's units.
    spent: U256,
    /// Actions of the steps before.
    actions: u64,
    /// Filled by the check: what each limit leaves, and from what amount the owner is asked.
    rooms: Option<Vec<what_fits::Room>>,
    review: Option<(crate::policy::mandate::ReviewMode, U256)>,
}

/// [`policy_for`], or the same check for a [`Planned`] step. A plan changes nothing: it isn't recorded
/// as a decision, measures no earlier action again, and leaves the loss brake's record alone (whoever
/// asks about a plan says how the brake stands).
#[allow(clippy::too_many_arguments)]
async fn policy_with(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    call: &CallSpec,
    built: &BuiltCall,
    sim: &SimulationResult,
    dev: bool,
    mut planned: Option<&mut Planned>,
) -> Result<PolicyResult> {
    // Which schema governs this fleet decides which mandate the engine evaluates. Resolved once,
    // here, so no downstream code re-derives it.
    let schema = ctx.mandates.schema_state();
    // A mixed fleet does not refuse everything up front. The action is evaluated under the signed
    // fleet rules (`mixed_exit_rules`) and refused right after the engine classifies it, unless the
    // engine's own classification is "exit": a position decrease, a reduce-only Core order, or a
    // swap into the accounting token. Nothing else runs until the owner signs limits that include
    // the new wallet.
    let mixed_refusal = schema.mixed_refusal();
    let g1 = (matches!(schema, crate::policy::g1_runtime::SchemaState::Global)
        || mixed_refusal.is_some())
    .then(|| ctx.mandates.active_global())
    .flatten();
    if let Some(refusal) = &mixed_refusal
        && g1.is_none()
    {
        return Err(Error::Config(refusal.clone()));
    }
    // A configured Safe whose setup has not started does not count toward coverage, so G1 can
    // govern while it is in config. It is never evaluated under a document that does not name it.
    if mixed_refusal.is_none()
        && let Some(g) = &g1
        && !crate::policy::g1_runtime::names_safe(g, machine)
    {
        return Err(Error::Config(crate::policy::g1_runtime::uncovered_refusal()));
    }

    // Under G1 the per-action caps come from a projection of the global document (see
    // `project_for_action`); under the per-chain schema the mandate is used as is.
    //
    // Through `governing_mandate`, which every read surface also asks, so the evaluation record's
    // stamp and the caps it was decided under come from one call.
    //
    // `None` here can only mean "no mandate": a mixed fleet already returned above with its own refusal.
    //
    // The facts (and with them the operating mode this lookup keys on) are confirmed first, so no
    // mandate is chosen from a mode the connection could fake.
    let before = planned.as_ref().map(|p| (p.spent, p.actions));
    let mut gathered = match &mut planned {
        Some(p) => p
            .facts
            .take()
            .ok_or_else(|| Error::Config("a planned step has no figures".into()))?,
        None => gather_facts(ctx, machine, cfg, call, built, sim, dev).await?,
    };
    // A Safe the limits named before it existed is covered only if its module counts value in the
    // currency the limits were signed in. Otherwise only exits run on it, as on a mixed fleet,
    // until the owner signs new limits.
    let currency_refusal = match (&g1, &mixed_refusal) {
        (Some(g), None) => predicted_currency_refusal(ctx, g, machine, cfg).await,
        _ => None,
    };
    let (mandate, stamp) = match &mixed_refusal {
        Some(refusal) => mixed_exit_rules(&ctx.mandates, &ctx.settings, machine)
            .ok_or_else(|| Error::Config(refusal.clone()))?,
        None => governing_mandate(ctx, machine, &sim.operating_mode)
            .ok_or_else(|| Error::MandateRequired(machine.to_string()))?,
    };
    let leaf_recipient = owner_leaf_for(ctx, machine, call).map(|l| l.recipient);
    let sent_to = fixed_recipient(ctx, machine, call);
    // The permission itself decides over Orbit's record of it.
    let recipient = sent_to.or(leaf_recipient);
    // The day's total is read only for an address with a signed daily limit, so a reading that
    // fails can hold back no other transfer.
    let day_of = recipient.filter(|r| {
        let caps = mandate.caps.per_target_daily.keys();
        caps.into_iter()
            .any(|k| k.eq_ignore_ascii_case(&r.to_checksum(None)))
    });
    let mut counters = counters_for(ctx, machine, gathered.ccy_decimals, day_of)?;

    // Under G1 the daily budget is global: spend on one chain consumes the other's headroom. The
    // per-safe ledgers stay the source; this replaces only the reading the cap compares against,
    // converted into the executing safe's accounting decimals.
    if let Some(g) = &g1 {
        let (spent, why) = {
            let now = chrono::Utc::now().timestamp();
            let guard = ctx.indexer.lock().unwrap();
            fleet_day(
                ctx,
                g,
                gathered.ccy_decimals,
                now,
                &DayReads::new(&guard, now),
            )
        };
        if let Some(v) = spent {
            counters.spent_24h_raw = v;
        }
        if why.is_some() {
            counters.spend_incomplete = why;
        }
        // The recipient's daily total is the fleet's too, under the same document. One that can't be
        // read in full is not there, which the cap refuses.
        if let Some(r) = day_of {
            counters.spent_24h_to_recipient = match fleet_sent_to(
                ctx,
                g,
                machine,
                r,
                gathered.ccy_decimals,
            ) {
                Ok((sent, unmatched)) => {
                    counters.unmatched_until = unmatched;
                    Some(sent)
                }
                Err(e) => {
                    tracing::warn!(error = %e, "the fleet's 24h total to this recipient is incomplete");
                    counters.spend_incomplete.get_or_insert(e);
                    None
                }
            };
        }
    }
    if let Some((spent, actions)) = before {
        counters.spent_24h_raw = counters.spent_24h_raw.saturating_add(spent);
        counters.actions_last_hour += actions;
        counters.actions_last_day += actions;
    }
    // Re-measure held actions first, so a loss found now is in the window this check evaluates
    // (and its hold is lifted).
    if before.is_none()
        && let Some(cfg) = ctx.settings.machines.get(machine)
    {
        // A way out never waits for losses that are still open.
        let way_out = manifest_direction(ctx, machine, gathered.position_id.as_deref(), call)
            == Some(crate::instructions::direction::Direction::Decrease);
        if !way_out {
            breaker::open_losses::look(ctx, machine, cfg).await;
        }
        breaker::remeasure_holds(ctx, machine, cfg).await;
    }
    if before.is_none() {
        counters.breaker = breaker_with(
            ctx,
            machine,
            &mandate,
            gathered.nav_raw,
            gathered.breaker_cooldown_s,
            chrono::Utc::now().timestamp(),
        )?
        .map(|status| status.state);
    }
    // An outstanding unmeasured action on this position. Retryable holds are re-measured first;
    // an unreadable ledger holds increases (fails closed), never exits.
    if let Some(pid) = gathered.position_id.as_deref() {
        counters.unmeasured = match breaker::unmeasured_holds(&ctx.indexer, machine) {
            Ok(holds) => holds.into_iter().find(|h| h.position_id == pid).map(|h| {
                crate::policy::engine::LossHold {
                    ref_id: h.ref_id,
                    owner_reset_only: h.owner_reset_only,
                    remeasure_only: h.remeasure_only,
                }
            }),
            Err(e) => Some(crate::policy::engine::LossHold {
                ref_id: format!("the loss record could not be read: {e}"),
                owner_reset_only: false,
                remeasure_only: false,
            }),
        };
    }
    // Staleness is scoped to the action's position: only its governing packages' feed ages count,
    // and content-only governance is exempt.
    let view = ctx
        .staleness
        .feed_view(machine, gathered.position_id.as_deref());
    let tier = crate::policy::effective_tier(&mandate, view);
    // Resolve severity with provenance so the deny can distinguish a curator-flagged caution from
    // a fail-closed no-verified-data default.
    let severity_res = ctx
        .severity
        .severity_resolution(machine, gathered.position_id.as_deref());
    let severity = severity_res.level();

    let facts = ActionFacts {
        call,
        built,
        sim,
        notional_raw: gathered.notional_raw,
        is_debt_position: gathered.is_debt_position,
        position_id: gathered.position_id.clone(),
        nav_raw: gathered.nav_raw,
        nav_unavailable_reason: gathered.nav_unavailable_reason,
        core_order_direction: gathered.core_order_direction,
        position_value_after_raw: gathered.position_value_after_raw,
        ccy_decimals: gathered.ccy_decimals,
        swap_into_accounting: gathered.swap_into_accounting,
        matrix: gathered.matrix.clone(),
        feed: feed_facts(
            ctx,
            machine,
            gathered.position_id.as_deref(),
            gathered.acct_ccy,
            gathered.ccy_decimals,
        ),
        manifest_direction: manifest_direction(ctx, machine, gathered.position_id.as_deref(), call),
        harvest_refusal: harvest_refusal(ctx, machine, call),
        leaf_recipient,
        fixed_recipient: sent_to,
        unread_recipient: capped_but_unread(
            &mandate.caps,
            call,
            built,
            ctx.libraries.get(machine),
            &[cfg.safe, cfg.module],
            recipient,
        ),
        starts_exit: starts_declared_exit(ctx, machine, call),
        collect_record_open: declared_collect_record(ctx, machine, call),
        core_open_position: gathered.core_open_position,
        core_close_unread: gathered.core_close_unread,
        feed_age_s: view.age_s,
    };
    // A draft: the engine is pure, so its output is not serializable until a stamp says what
    // governed the decision. The stamp goes on at the end of this function, after the global gate.
    // A governing feed the curator refused (402) is the staleness's cause; the deny names it and
    // points to billing.
    let feed_refused = ctx
        .severity
        .feed_refusal(machine, gathered.position_id.as_deref());
    let evaluate = |facts: &ActionFacts<'_>| {
        crate::policy::engine::evaluate_with_reasons(
            &mandate,
            facts,
            &counters,
            tier,
            severity,
            severity_res.unverified_reason(),
            severity_res.not_covered(),
            feed_refused.as_deref(),
            &sim.operating_mode,
        )
    };
    let mut result = evaluate(&facts);
    // How the position is left, said before money goes in and with the request to take it out.
    // Words only: no rule reads them.
    let notes = exit_notes(
        ctx,
        machine,
        gathered.position_id.as_deref(),
        result.classification == "increase",
        facts.starts_exit,
    );
    result.warnings.extend(notes);
    // On a mixed fleet only an exit goes on to be decided; every other action stops here with the plain fix.
    if let Some(refusal) = &mixed_refusal
        && !mixed_fleet_permits(result.classification)
    {
        return Err(Error::Config(refusal.clone()));
    }
    if let Some(refusal) = &currency_refusal
        && !mixed_fleet_permits(result.classification)
    {
        return Err(Error::Config(refusal.clone()));
    }

    // G1: the caps that divide by global NAV. Runs alongside the per-action evaluation above,
    // first-deny-wins, and both rule lists are merged into one record so an operator sees every rule that ran.
    let mut other_safes_unconfirmed = false;
    let mut position_limit = None;
    if let Some(g) = &g1 {
        let (global_denial, global_rules, provenance) = global_gate(
            ctx,
            machine,
            cfg,
            g,
            &gathered,
            result.classification == "increase",
            dev,
        )
        .await;
        result.rules_evaluated.extend(global_rules);
        other_safes_unconfirmed = provenance
            .as_ref()
            .is_some_and(|p| p.other_safes_unconfirmed);
        position_limit = provenance
            .as_ref()
            .and_then(|p| in_units(p.position_limit?, facts.ccy_decimals));
        if let Some(p) = provenance {
            // Provenance rides the result: when a cap denies, "against what NAV, measured when" is
            // answerable from the same object that carries the refusal.
            result.warnings.push(format!(
                "global snapshot basis {} | NAV {} (conservative {}) | {}",
                p.basis,
                p.global_nav,
                p.conservative,
                p.safes
                    .iter()
                    .map(|s| format!(
                        "{}: nav {} block {} age {}s{}",
                        s.safe,
                        s.nav,
                        s.block,
                        s.data_age_seconds,
                        if s.excluded_stale {
                            " EXCLUDED-STALE"
                        } else {
                            ""
                        }
                    ))
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        }
        // A global cap denies outright, over Allow and NeedsReview, never over a per-action Deny.
        // See `apply_global_denial`.
        result.verdict = apply_global_denial(
            std::mem::replace(&mut result.verdict, Verdict::Allow),
            global_denial,
        );
    }

    if let Some(p) = &mut planned {
        p.rooms = what_fits::rooms(&mandate, &facts, &counters, position_limit);
        p.review = what_fits::review_above(&mandate, &counters, facts.ccy_decimals);
    }
    // A limit that refused also says how much would fit. A Hyperliquid order's limits come from its
    // account, and a borrow's from what it leaves behind, so nothing is said there.
    let refused_by = match &result.verdict {
        Verdict::Deny { rule, .. }
            if before.is_none() && !gathered.is_core_order && !gathered.is_debt_position =>
        {
            what_fits::by_amount(rule, position_limit)
        }
        _ => None,
    };
    let fits = match refused_by {
        None => None,
        Some(false) => Some(what_fits::NO_AMOUNT.to_owned()),
        Some(true) => {
            let rooms = what_fits::rooms(&mandate, &facts, &counters, position_limit);
            let mut named = None;
            if let Some((tight, others)) = rooms.as_deref().and_then(|r| r.split_first()) {
                // The amount goes through the whole check once before it is named.
                let mut refused = None;
                if !tight.left.is_zero() {
                    let mut smaller = facts;
                    smaller.position_value_after_raw =
                        what_fits::position_after(&smaller, tight.left);
                    smaller.notional_raw = Some(tight.left);
                    gathered.position_value_after_raw = smaller.position_value_after_raw;
                    gathered.notional_raw = smaller.notional_raw;
                    if let Verdict::Deny { explanation, .. } = evaluate(&smaller).verdict {
                        refused = Some(explanation);
                    } else if let Some(g) = &g1 {
                        refused = global_gate(ctx, machine, cfg, g, &gathered, true, dev)
                            .await
                            .0
                            .map(|d| d.explanation);
                    }
                }
                if refused.is_none() {
                    let more = (tight.rule == "caps.daily_deployment")
                        .then(|| {
                            let d = gathered.ccy_decimals;
                            let limit = parse_amount(&mandate.caps.daily_deployment, d).ok()?;
                            let now = chrono::Utc::now().timestamp();
                            let frees = day_frees_up(ctx, machine, d, limit, now, 1).ok()?;
                            let (at, raw) = *frees.first()?;
                            // Never more than the next limit leaves.
                            let next = others.first().map(|r| r.left - tight.left);
                            Some((at, next.map_or(raw, |n| raw.min(n))))
                        })
                        .flatten();
                    let review =
                        what_fits::review_above(&mandate, &counters, gathered.ccy_decimals);
                    named = Some(what_fits::sentence(
                        tight,
                        more,
                        review,
                        gathered.ccy_decimals,
                        counted_in(ctx, machine, gathered.ccy_decimals).as_deref(),
                    ));
                } else {
                    named = refused.as_deref().map(what_fits::other_reason);
                }
            }
            Some(named.unwrap_or_else(|| what_fits::NOT_CHECKED.to_owned()))
        }
    };
    if let Some(fits) = fits
        && let Verdict::Deny { explanation, .. } = &mut result.verdict
    {
        for words in std::iter::once(explanation).chain(&mut result.limit_in_words) {
            let stop = if words.ends_with('.') { "" } else { "." };
            words.push_str(&format!("{stop} {fits}"));
        }
    }

    // Facts no reference could double-check are marked, never refused. The other Safes' HyperCore count too.
    let unconfirmed = gathered
        .facts_unconfirmed
        .as_deref()
        .or(other_safes_unconfirmed.then_some(CORE_UNCONFIRMED));
    reference_unavailable::apply(&mut result, unconfirmed);

    // The draft becomes a reportable result here only, with the stamp from the same
    // `governing_mandate` call that chose the mandate the engine evaluated. `PolicyDraft` does not
    // serialize, and `stamp` is the only constructor.
    let result = result.stamp(stamp);

    if before.is_some() {
        return Ok(result);
    }
    ctx.audit.record(
        "policy",
        machine,
        &sim.operating_mode,
        AuditOutcome::PolicyEvaluated,
        &{
            // Same stamp as the returned record and the ledger row.
            let mut a = serde_json::Map::new();
            result.governance.embed(&mut a);
            a.insert(
                "verdict".into(),
                serde_json::to_value(&result.verdict).unwrap_or_default(),
            );
            a.insert("classification".into(), result.classification.into());
            if mixed_refusal.is_some() {
                // The row says this ran on a mixed fleet.
                a.insert("mixed_fleet".into(), "mixed, exit allowed".into());
                // Whether the signed document names this Safe.
                a.insert(
                    "named_by_signed_limits".into(),
                    g1.as_ref()
                        .is_some_and(|g| crate::policy::g1_runtime::names_safe(g, machine))
                        .into(),
                );
            }
            if let Some(note) = &result.facts_unconfirmed {
                a.insert("facts_unconfirmed".into(), note.clone().into());
            }
            a.insert(
                "call".into(),
                serde_json::Value::String(built.summary_json.clone()),
            );
            serde_json::Value::Object(a).to_string()
        },
        None,
        None,
        None,
        None,
    );
    Ok(result)
}

/// Advisory setup gaps for the simulate-time policy block: the same relevant checks the
/// execute-time hard gate (`preflight::gate`) would run, surfaced without blocking simulation.
/// Only `missing` checks are attached; `None` when there is no relevant requirement or nothing
/// is missing. No extra RPC reads when there is no relevant requirement.
async fn setup_gaps(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    call: &CallSpec,
) -> Option<serde_json::Value> {
    // The same function the gate calls, returning the same two sets, so simulate and execute agree
    // on the scoped set structurally.
    let (checks, dormant) =
        crate::setup::preflight::scoped_checks(ctx, machine, cfg, lib, call).await;
    let checks: Vec<&crate::setup::Check> = checks.iter().collect();
    setup_gaps_value(&checks, &dormant)
}

/// The `setup_gaps` block from the scoped checks. Every missing check is shown; `gate_will_block`
/// and `instructions` come from the gate's own blocking partition
/// (`preflight::blocking_and_suspect`), so a non-blocking check never withholds an exit.
fn setup_gaps_value(
    checks: &[&crate::setup::Check],
    dormant: &[crate::setup::preflight::DormantLane],
) -> Option<serde_json::Value> {
    let owned: Vec<crate::setup::Check> = checks.iter().map(|c| (*c).clone()).collect();
    let (blocking, suspect) = crate::setup::preflight::blocking_and_suspect(&owned);
    let missing: Vec<&crate::setup::Check> =
        blocking.iter().chain(suspect.iter()).copied().collect();
    if missing.is_empty() && dormant.is_empty() {
        return None;
    }
    let instructions: Vec<String> = blocking
        .iter()
        .filter_map(|c| c.fix.as_ref().map(crate::setup::instruction_line))
        .collect();
    let mut out = serde_json::json!({
        "checks": missing,
        "instructions": instructions,
        "gate_will_block": !blocking.is_empty(),
    });
    // Dormant lanes are reported even when nothing is missing: an unmet requirement on a lane this
    // transfer does not use is a fact about the install, not why anything was refused.
    if !dormant.is_empty()
        && let Some(obj) = out.as_object_mut()
    {
        obj.insert("dormant_lanes".into(), serde_json::json!(dormant));
        obj.insert(
            "dormant_note".into(),
            serde_json::json!(
                "these declared requirements belong to lanes THIS call does not use: not \
                 checked, not blocking, and not a reason this action would fail. verify_setup \
                 covers them."
            ),
        );
    }
    Some(out)
}

/// Before a deposit into a position whose governing package declares `async_actions`, say
/// plainly when this Safe cannot receive the receipt its later withdrawal request hands back.
/// Warns; never refuses.
///
/// Only a call that resolves to `increase` (the same declared order `classify` uses; see
/// `provenance::resolve_direction`) is considered. The slot is read only when all of that
/// holds, and only a read, empty slot warns.
async fn exit_receipt_warning<P: alloy::providers::Provider>(
    ctx: &PipelineCtx,
    machine: &str,
    call: &CallSpec,
    safe: Address,
    provider: &P,
) -> Option<serde_json::Value> {
    if safe == Address::ZERO {
        return None;
    }
    let CallSpec::ManagePosition { mgmt_action, .. } = call else {
        return None;
    };
    // No governed declaration, or one that could not be read: the deposit is not established, so
    // there is nothing to warn about (`None` propagates).
    let deposit = governed_declaration(ctx, machine, call, |_, _, _, governors| {
        matches!(
            crate::packages::provenance::resolve_direction(governors, mgmt_action),
            Some((crate::instructions::direction::Direction::Increase, _))
        )
    })?;
    if !deposit {
        return None;
    }
    let handler = crate::safe_fallback::fallback_handler(provider, safe)
        .await
        .ok();
    crate::safe_fallback::receipt_warning(handler)
}

/// Which backend simulate_action runs on, and a note when an explicit choice is overridden.
///
/// - Swaps and bridges need flow evidence (output >= min_out, fee skim, source-send validation);
///   eth_call cannot simulate them meaningfully.
/// - A call a mandate governs is priced by policy, which needs per-token Safe deltas only a fork
///   or Tenderly produces; a governed simulate uses execute's own facts backend.
/// - Otherwise the caller's choice, defaulting to the cheap eth_call.
pub fn simulate_backend(
    call: &CallSpec,
    requested: Option<SimBackend>,
    governed: bool,
    facts: SimBackend,
) -> (SimBackend, Option<String>) {
    let explicit_eth_call = requested == Some(SimBackend::EthCall);
    if matches!(call, CallSpec::Swap { .. } | CallSpec::Bridge { .. })
        && requested.unwrap_or(SimBackend::EthCall) == SimBackend::EthCall
    {
        let note = explicit_eth_call.then(|| {
            "explicit backend \"eth_call\" ignored for a swap/bridge: swaps and bridges require flow evidence \
             (balance deltas at the Safe), which only the fork/tenderly backends produce"
                .to_string()
        });
        return (SimBackend::Fork, note);
    }
    let priced = governed && !matches!(call, CallSpec::Raw { .. });
    match requested {
        None if priced => (facts, None),
        Some(SimBackend::EthCall) if priced => (
            facts,
            Some(
                "explicit backend \"eth_call\" ignored: a mandate governs this Safe, and policy can only price \
                 the action from balance deltas at the Safe, which only the fork/tenderly backends produce \
                 (the same evidence execute_action uses)"
                    .to_string(),
            ),
        ),
        Some(b) => (b, None),
        None => (SimBackend::EthCall, None),
    }
}

/// The refusal `execute_action` would make for this call on facts already known now, outside
/// the policy block and the setup checks, using the same predicates execute uses
/// (`writes::execute`, `preflight`). Includes the connection gate execute applies: `None` when
/// a live send would pass it, else the blocker, its sentence and when Orbit checks again.
async fn send_gate(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    only_closes: bool,
) -> Option<(
    crate::writes::execute::ExecuteBlocker,
    String,
    u64,
    Option<String>,
)> {
    use crate::writes::execute::ExecuteBlocker;
    let balances = ctx
        .indexer
        .lock()
        .ok()?
        .latest_snapshot(machine)
        .ok()
        .flatten()
        .map(|r| r.balances_json);
    let poll = ctx.settings.mcp.poll_interval_s;
    let endpoints = ctx
        .settings
        .rpc_urls
        .get(&cfg.chain)
        .map(|e| e.list())
        .unwrap_or_default();
    // A simulation only asks whether the send would clear a failed-reading pause (records
    // nothing); the send clears and audits it.
    let checked = crate::onboard::reference_rpc::confirm_unless_checked_clearing(
        &ctx.settings.state_dir(),
        &cfg.chain,
        ctx.providers
            .get(&cfg.chain)
            .ok()
            .map(|p| (p, endpoints.as_slice())),
        cfg.safe,
        cfg.module,
        balances.as_deref(),
        &crate::onboard::reference_rpc::configured_safe_addresses(&ctx.settings, &cfg.chain),
        crate::onboard::reference_reads::Tuning::from_fork(&ctx.settings.fork),
        false,
        only_closes,
    )
    .await;
    match checked {
        Ok(_) => None,
        // The failed read comes from the same record read as the sentence, never from a second read.
        Err(crate::Error::NetworkPaused {
            sentence,
            failed_read,
        }) => Some((
            ExecuteBlocker::ConnectionPaused,
            sentence,
            poll,
            failed_read,
        )),
        // The fresh check found the connection behind the network.
        Err(crate::Error::PolicyDenied {
            rule, explanation, ..
        }) if rule == crate::onboard::reference_rpc::CONNECTION_BEHIND_RULE => Some((
            ExecuteBlocker::ConnectionUnconfirmed,
            explanation,
            poll,
            None,
        )),
        Err(e) => Some((ExecuteBlocker::ConnectionPaused, e.to_string(), poll, None)),
    }
}

fn execute_blocker(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    built: &BuiltCall,
    call: &CallSpec,
    target: crate::writes::ExecTarget,
    // A declared exit with evidence of reduction is not held by the pause.
    declared_exit_evidenced: bool,
) -> Option<crate::writes::execute::ExecuteBlocker> {
    use crate::writes::execute::{ExecuteBlocker, dev_contamination, mainnet_blocker, pause_binds};
    if crate::setup::preflight::unsupported_bridge(cfg, call).is_some() {
        return Some(ExecuteBlocker::UnsupportedBridge);
    }
    // A subscription approval is covered by the owner's confirmed price quote, read by exactly the
    // rule execute reads (both targets). Anything that is not a subscription approval is untouched.
    let provenance = ctx
        .provenance
        .read()
        .ok()
        .and_then(|p| p.get(machine).cloned())
        .unwrap_or_default();
    if let Err(fault) = crate::writes::execute::subscription_consent_for(
        lib,
        built,
        machine,
        cfg,
        &provenance,
        &ctx.settings.state_dir(),
        chrono::Utc::now().timestamp(),
    ) {
        return Some(fault.blocker());
    }
    if !matches!(target, crate::writes::ExecTarget::Mainnet) {
        return None;
    }
    let non_dev = crate::chain::signer::is_non_dev_signer(&ctx.settings.signer);
    let paused = ctx
        .indexer
        .lock()
        .unwrap()
        .execution_paused(ctx.settings.mcp.execution_paused)
        .map(|p| pause_binds(p, declared_exit_evidenced))
        .map_err(|_| ());
    mainnet_blocker(non_dev, paused).or_else(|| {
        dev_contamination(
            ctx.settings.dev_rpc_urls.contains_key(&cfg.chain),
            ctx.forks.dev_writes(&cfg.chain),
        )
    })
}

/// The one field agents read before executing.
pub(crate) fn readiness(
    success: bool,
    policy: Option<&serde_json::Value>,
    blocker: Option<crate::writes::execute::ExecuteBlocker>,
) -> (bool, String) {
    let says = |ready: bool, next: &str| (ready, next.to_string());
    if !success {
        return says(
            false,
            "The simulation failed, so nothing can be sent. See `error` for why.",
        );
    }
    if let Some(b) = blocker {
        return says(false, b.next());
    }
    let Some(p) = policy else {
        return says(
            false,
            "Policy gave no answer. Simulate again; Orbit checks your limits again before anything is sent.",
        );
    };
    if p.get("error").is_some() {
        return says(
            false,
            "Your limits could not be checked; see `policy.explanation`. Orbit checks them again before anything is sent.",
        );
    }
    // The same missing checks execute_action's preflight gate refuses on, whatever the verdict: name the step to do first.
    let gaps = p.get("setup_gaps");
    if gaps
        .and_then(|g| g.get("gate_will_block"))
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        let step = gaps
            .and_then(|g| g.get("instructions"))
            .and_then(|i| i.get(0))
            .and_then(serde_json::Value::as_str);
        return match step {
            Some(step) => (
                false,
                format!(
                    "A setup step is needed before this can run: {}. Then simulate again.",
                    step.trim_end_matches('.')
                ),
            ),
            None => says(
                false,
                "A setup step is needed before this can run. See `policy.setup_gaps`, then simulate again.",
            ),
        };
    }
    match p.get("verdict").and_then(|v| v.as_str()) {
        Some("allow") => says(true, "Ready: run execute_action with this sim_receipt."),
        Some("needs_review") => says(
            true,
            "Ready: executing will ask the owner to approve it first.",
        ),
        Some("deny") => says(
            false,
            reference_unavailable::deny_next(p)
                .unwrap_or("Your limits do not allow this action. See `policy.remediation`."),
        ),
        _ => says(
            false,
            "This simulation is not ready to execute. Simulate again.",
        ),
    }
}

/// simulate_action's backend: sim + policy context attached. A missing mandate does not fail
/// simulation; it shows up in the policy block, and execution is where it refuses.
pub async fn simulate_with_policy(
    ctx: &PipelineCtx,
    machine: &str,
    call: &CallSpec,
    // None = caller didn't choose (default). Some(_) = explicit choice, never silently substituted.
    backend: Option<SimBackend>,
    from: Address,
    // What this sim rehearses. A mainnet-targeted sim may not run on a dev endpoint or a
    // dev-contaminated fork; `fresh_endpoint` enforces it.
    target: crate::writes::ExecTarget,
    // Published phase cursor, so a deadline that fires while this call is still running can name where it was.
    stall: &crate::writes::timings::StallMarker,
) -> Result<SimulationResult> {
    // The phases are the same four every simulate walks (resolution, simulation, policy,
    // annotation); boundaries live here because this layer knows what a phase is.
    let run_ctx = ctx.for_run(crate::writes::RunOn::from_target(target))?;
    let ctx = &run_ctx;
    let mut timings = crate::writes::timings::Timings::marked(stall.clone());
    let cfg = ctx.cfg(machine)?;
    let lib = ctx.lib(machine)?;
    // A rehearsal on a fork has its own clock; there the leaf's own check answers.
    if crate::writes::RunOn::from_target(target) != crate::writes::RunOn::Fork {
        refuse_top_up_too_early(ctx, machine, call).await?;
    }
    let resolved = crate::heap_future::on_heap(|| resolve_call(ctx, machine, cfg, call)).await?;
    let requote_note = resolved.requote;
    let claim = resolved.claim;
    let call = &resolved.call;
    // Swaps and bridges need flow evidence (output >= min_out, fee skim / source-send validation);
    // a governed call is priced by policy, which needs the same flow evidence execute uses; see
    // [`simulate_backend`].
    let cfg_chain = ctx.cfg(machine)?.chain.clone();
    // A mixed fleet's exit is decided by policy, so it gets the same flow-evidence backend a governed call does.
    let governed = governing_mandate(ctx, machine, &operating_mode_for(ctx, machine)).is_some()
        || mixed_exit_rules(&ctx.mandates, &ctx.settings, machine).is_some();
    let (backend, backend_override_ignored) =
        simulate_backend(call, backend, governed, facts_backend(ctx, &cfg_chain));
    let built = build_governed_call(ctx, machine, cfg, lib, call, claim.as_ref())?;
    timings.phase("resolution");
    let mut sim = crate::heap_future::on_heap(|| {
        simulate(
            machine,
            cfg,
            &built,
            from,
            backend,
            &ctx.providers,
            &ctx.forks,
            &ctx.receipts,
            &ctx.settings,
            ctx.tenderly.as_ref(),
            target,
        )
    })
    .await?;

    timings.phase("simulation");
    sim.backend_override_ignored = backend_override_ignored;
    // A failed sim is never re-labeled as a policy classification: the verdict is sim_failed with
    // the decoded on-chain error, and no policy language is attached. The one rename
    // (`limit_refusal::name_the_limit`) is the exchange's `swap_failed` to `return_below_minimum`,
    // on the minimum refusal's own values; the selector and raw revert stay as the evidence.
    if !sim.success {
        let refusal = crate::heap_future::on_heap(|| {
            explain_failed_step_with_limits(ctx, machine, cfg, call, sim.error.as_mut())
        })
        .await;
        let mut block = sim_failed_policy_block(sim.error.as_ref());
        if let Some(refusal) = refusal
            && let Some(obj) = block.as_object_mut()
        {
            obj.insert(
                "refusal".into(),
                serde_json::to_value(refusal).unwrap_or_default(),
            );
        }
        if let Some(gaps) =
            crate::heap_future::on_heap(|| setup_gaps(ctx, machine, cfg, lib, call)).await
            && let Some(obj) = block.as_object_mut()
        {
            obj.insert("setup_gaps".into(), gaps);
        }
        if matches!(call, CallSpec::Bridge { .. })
            && let Some(obj) = block.as_object_mut()
        {
            obj.insert(
                "settlement".into(),
                bridge_settlement_note(&ctx.settings, call),
            );
        }
        sim.policy = Some(block);
        // A sim that failed still cost what it cost; it is recorded in the profile too.
        timings.phase("annotation");
        sim.timings = Some(timings.json());
        let (ready, next) = readiness(
            sim.success,
            sim.policy.as_ref(),
            execute_blocker(ctx, machine, cfg, lib, &built, call, target, false),
        );
        sim.ready_to_execute = Some(ready);
        sim.next = Some(next);
        return Ok(sim);
    }
    // A Core transfer is checked against Core's state before the policy verdict; a typed refusal
    // here is the answer, not a simulation. What the preflight can only report travels with the simulation.
    let transfer_plan_sim =
        crate::heap_future::on_heap(|| core_transfer::gather(ctx, machine, cfg, call, &sim))
            .await?;
    // The amount in plain USDC, so a unit slip shows before sending.
    let transfer_amount_line = transfer_plan_sim
        .as_ref()
        .and_then(core_transfer::amount_line);
    let mut transfer_notes = transfer_plan_sim.map(|plan| plan.notes).unwrap_or_default();
    // Said before the money goes, and only here: the send doesn't wait for this read.
    if core_transfer::is_perp_deposit(ctx, machine, call) {
        transfer_notes.extend(core_transfer::way_back_note(ctx, machine, cfg.safe).await);
    }
    let policy_value = Some(
        match crate::heap_future::on_heap(|| {
            policy_for(
                ctx,
                machine,
                cfg,
                call,
                &built,
                &sim,
                matches!(target, ExecTarget::Dev),
            )
        })
        .await
        {
            Ok(p) => serde_json::to_value(&p).unwrap_or_default(),
            // The one exemption check, shared with execution.
            Err(Error::MandateRequired(m)) => {
                crate::policy::ever_governed::simulate_without_mandate(
                    &ctx.mandates,
                    call,
                    m,
                    &exemption_leaf(ctx, machine, call),
                )
            }
            Err(e) => policy_error_value(e),
        },
    );
    timings.phase("policy");
    sim.policy = policy_value;
    if !transfer_notes.is_empty()
        && let Some(policy) = sim.policy.as_mut().and_then(|p| p.as_object_mut())
    {
        policy.insert(
            "core_transfer_notes".into(),
            serde_json::json!(transfer_notes),
        );
    }
    if let Some(line) = transfer_amount_line
        && let Some(policy) = sim.policy.as_mut().and_then(|p| p.as_object_mut())
    {
        policy.insert("core_transfer_amount".into(), serde_json::json!(line));
    }

    if matches!(call, CallSpec::Swap { .. })
        && let (Some(policy_v), Some(constraints)) = (
            sim.policy.as_mut(),
            crate::heap_future::on_heap(|| swap_constraints(ctx, cfg)).await,
        )
        && let Some(obj) = policy_v.as_object_mut()
    {
        obj.insert("swap_constraints".into(), constraints);
    }
    if let (Some(policy_v), Some(note)) = (sim.policy.as_mut(), requote_note)
        && let Some(obj) = policy_v.as_object_mut()
    {
        obj.insert("requote".into(), note);
    }
    if let (Some(policy_v), Some(gaps)) = (
        sim.policy.as_mut(),
        crate::heap_future::on_heap(|| setup_gaps(ctx, machine, cfg, lib, call)).await,
    ) && let Some(obj) = policy_v.as_object_mut()
    {
        obj.insert("setup_gaps".into(), gaps);
    }
    if let Ok(provider) = ctx.providers.get(&cfg.chain)
        && let Some(w) = crate::heap_future::on_heap(|| {
            exit_receipt_warning(ctx, machine, call, cfg.safe, provider)
        })
        .await
        && let Some(obj) = sim.policy.as_mut().and_then(|v| v.as_object_mut())
    {
        obj.insert("exit_readiness".into(), w);
    }
    if matches!(call, CallSpec::Bridge { .. })
        && let Some(obj) = sim.policy.as_mut().and_then(|v| v.as_object_mut())
    {
        obj.insert(
            "settlement".into(),
            bridge_settlement_note(&ctx.settings, call),
        );
    }

    timings.phase("annotation");
    sim.timings = Some(timings.json());

    ctx.audit.record(
        "simulate_action",
        machine,
        // The backend that actually produced the receipt (sim.backend reflects an automatic
        // fork→fallback), not merely the requested one.
        &sim.backend,
        AuditOutcome::Simulated,
        &serde_json::json!({
            "sim_receipt": sim.sim_receipt.id,
            "success": sim.success,
            "backend_used": sim.backend,
            "sim_backend_fallback_from": sim.sim_backend_fallback_from,
            "call": built.summary_json,
        })
        .to_string(),
        None,
        None,
        None,
        sim.error.as_ref().map(|e| e.code.as_str()),
    );
    // The same predicate execute reads, carried on the policy block. Only an explicit `true`
    // exempts; anything else leaves the pause bound.
    let declared_exit_evidenced = matches!(
        sim.policy
            .as_ref()
            .and_then(|p| p.get("declared_exit_evidenced")),
        Some(serde_json::Value::Bool(true))
    );
    // The live-send connection gate, checked (and run on demand) here too, so "Ready" is never
    // followed by a refusal for it.
    let gate = if matches!(target, crate::writes::ExecTarget::Mainnet) && !cfg.safe.is_zero() {
        crate::heap_future::on_heap(|| {
            send_gate(ctx, machine, cfg, core_perp::only_closes(cfg, &built, &sim))
        })
        .await
    } else {
        None
    };
    if let Some((blocker, words, eta_s, failed_read)) = &gate
        && let Some(obj) = sim.policy.as_mut().and_then(|v| v.as_object_mut())
    {
        obj.insert(
            "send_gate".into(),
            serde_json::json!({"ready": false, "why": words, "checks_again_within_s": eta_s}),
        );
        // A paused network names the one call that checks it again now.
        if matches!(
            blocker,
            crate::writes::execute::ExecuteBlocker::ConnectionPaused
        ) && let Some(gate) = obj.get_mut("send_gate")
        {
            gate["use_instead"] = serde_json::json!({"tool": "recheck_network_pause"});
        }
        // A pause from a reading that failed names that read (its own error text, no URLs) beside the plain sentence.
        if let Some(failed_read) = failed_read
            && let Some(gate) = obj.get_mut("send_gate")
        {
            gate["failed_read"] = serde_json::json!(crate::redact::no_urls(failed_read));
        }
    }
    // "Ready" is never followed by an agent wallet too short to pay for the send: the same limit
    // and fee execute signs with.
    let gas_short = if matches!(target, crate::writes::ExecTarget::Mainnet) {
        crate::heap_future::on_heap(|| {
            operator_gas_blocker(ctx, cfg, &built, sim.gas_budget.as_ref())
        })
        .await
    } else {
        None
    };
    if let Some(words) = &gas_short
        && let Some(obj) = sim.policy.as_mut().and_then(|v| v.as_object_mut())
    {
        obj.insert("operator_gas".into(), words.clone());
    }
    let (ready, next) = readiness(
        sim.success,
        sim.policy.as_ref(),
        execute_blocker(
            ctx,
            machine,
            cfg,
            lib,
            &built,
            call,
            target,
            declared_exit_evidenced,
        )
        .or(gate.map(|(b, ..)| b))
        .or(gas_short
            .is_some()
            .then_some(crate::writes::execute::ExecuteBlocker::OperatorGasShort)),
    );
    sim.ready_to_execute = Some(ready);
    sim.next = Some(next);
    Ok(sim)
}

/// The agent wallet's shortfall for this simulated send, as the `policy.operator_gas` block, or
/// `None` when it can pay or Orbit couldn't tell (execute then checks again).
async fn operator_gas_blocker(
    ctx: &PipelineCtx,
    cfg: &MachineConfig,
    built: &BuiltCall,
    budget: Option<&crate::writes::gas::GasBudget>,
) -> Option<serde_json::Value> {
    let operator = ctx.operator?;
    let limit = budget?.limit;
    let provider = ctx.providers.get(&cfg.chain).ok()?;
    let tx = alloy::rpc::types::TransactionRequest::default().value(built.value);
    let (have, need) =
        crate::writes::execute::operator_gas_short(provider, operator, &tx, limit).await?;
    Some(serde_json::json!({
        "sufficient": false,
        "balance_wei": have.to_string(),
        "needed_wei": need.to_string(),
        "why": crate::error::operator_gas_short_sentence(&cfg.chain),
    }))
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ExecOutcome {
    Executed(ExecutionResult),
    PendingConfirmation {
        pending_id: String,
        reason: String,
        approve_hint: String,
    },
}

/// The agent-facing hint for a review that was just queued. On the dev target it is a practice
/// run; on a live target it says how the review resolves (veto window: when it executes;
/// explicit: that it will not until approved, and how to approve).
pub(crate) fn review_hint(
    mode: crate::policy::mandate::ReviewMode,
    resolve_after: Option<i64>,
    target: &ExecTarget,
) -> String {
    if matches!(target, ExecTarget::Dev) {
        return "Practice run: on the live Safe this would wait for an owner's approval. \
                Nothing was sent and nothing was queued for the owner."
            .to_string();
    }
    match mode {
        crate::policy::mandate::ReviewMode::VetoWindow => format!(
            "veto window: executes automatically at unix {} unless an objection is recorded (record_review_outcome or the owner page)",
            resolve_after.unwrap_or_default()
        ),
        _ => format!(
            "explicit approval required: will NOT execute until the owner approves it with their wallet's signature (record_review_outcome with the user's quoted reply asks for it, or the owner page). {}",
            approve_hint()
        ),
    }
}

pub fn approve_hint() -> String {
    // Never the owner page's address or its token file in an agent answer; the agent opens the
    // page with the local opener.
    "Ask the owner to review it. If they say yes, call record_review_outcome with their quoted reply: it answers with a signing link for their wallet's signature, and nothing runs before they sign. They can also approve on the owner page, which open_owner_wizard opens on the computer where Orbit runs (the owner may not be at that computer). Never put the owner page's address in chat.".to_string()
}

/// Execute-time facts-sim backend order:
/// 1. the warm anvil fork is the default and works with nothing but an RPC URL,
/// 2. Tenderly is an optional accelerator, used when `[tenderly]` is configured and the chain
///    id is known to the simulate API.
///
/// Both produce the same flow evidence (per-token Safe deltas) that policy classifies on.
pub fn facts_backend(ctx: &PipelineCtx, chain: &str) -> SimBackend {
    if ctx.tenderly.is_some() && crate::writes::simulate::service_chain_id(chain).is_some() {
        SimBackend::Tenderly
    } else {
        SimBackend::Fork
    }
}

/// execute_action's backend. Policy always re-evaluates here with current counters; the
/// caller's sim_receipt still gates the actual signing.
///
/// This wrapper is the never-silent-failure boundary: every attempted execution (success,
/// revert, drop, or failure before a tx is sent) is recorded as a durable `operations` row with
/// a decoded reason, surfaced via list_incomplete_operations. Reviews (PendingConfirmation) are
/// not recorded here.
/// The review rail that governs `machine`, from the same resolver the engine evaluated under
/// (`governing_mandate`).
///
/// Under G1 this is the projection's `[global.review]`, the owner-signed window; under the
/// per-chain schema it is that safe's mandate review (via `effective_review`).
fn governing_review(
    ctx: &PipelineCtx,
    machine: &str,
    operating_mode: &str,
) -> Option<crate::policy::mandate::Review> {
    governing_mandate(ctx, machine, operating_mode).and_then(|(m, _)| m.effective_review())
}

/// When a review item resolves, given its mode and the governing review. Pure: a `veto_window`
/// item is due at `resolve_after` (quiet hours pause the clock) with a 24h scheduler-lateness
/// backstop; an `explicit_approval` item never auto-executes and expires at
/// `window_s × expiry_multiplier`.
fn schedule_review(
    now: i64,
    mode: crate::policy::mandate::ReviewMode,
    review: &crate::policy::mandate::Review,
    tz_offset_s: i64,
) -> (Option<i64>, i64) {
    match mode {
        crate::policy::mandate::ReviewMode::VetoWindow => {
            let due = crate::policy::review::resolve_after(
                now,
                review.window_s,
                review.quiet_hours.as_deref(),
                tz_offset_s,
            );
            (Some(due), due + 86_400)
        }
        _ => (
            None,
            now + review.window_s as i64 * review.expiry_multiplier as i64,
        ),
    }
}

/// What the no-mandate exemption reads about this call's leaf (see `ever_governed::Leaf`).
fn exemption_leaf<'a>(
    ctx: &'a PipelineCtx,
    machine: &str,
    call: &CallSpec,
) -> crate::policy::ever_governed::Leaf<'a> {
    crate::policy::ever_governed::Leaf::of(
        ctx.lib(machine).ok(),
        crate::policy::ever_governed::call_action(call),
        ctx.settings.machines.get(machine),
        &ctx.settings.state_dir(),
        ctx.operator,
    )
}

async fn execution_policy(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    call: &CallSpec,
    built: &BuiltCall,
    sim: &SimulationResult,
    dev: bool,
) -> Result<Option<crate::policy::PolicyResult>> {
    let policy = match policy_for(ctx, machine, cfg, call, built, sim, dev).await {
        Ok(p) => Some(p),
        // The one exemption check, shared with simulation.
        Err(Error::MandateRequired(m)) => {
            crate::policy::ever_governed::execute_without_mandate(
                &ctx.mandates,
                call,
                m,
                &exemption_leaf(ctx, machine, call),
            )?;
            None
        }
        Err(e) => return Err(e),
    };
    Ok(policy)
}

/// An action that spends, once its limits allow it, first looks at sends that were given up and
/// may have arrived since (`reliability::late_sends`). True when that changed what counts, so the
/// limits are decided again. A close, or anything else that doesn't spend, never waits for it.
async fn late_sends_changed_limits(
    ctx: &PipelineCtx,
    policy: Option<&crate::policy::PolicyResult>,
    target: ExecTarget,
    key: &str,
) -> bool {
    let spends = policy.is_some_and(|p| {
        crate::reliability::late_sends::asked_by(p.classification, p.declared_exit_evidenced)
            && !matches!(p.verdict, Verdict::Deny { .. })
    });
    if !spends || !matches!(target, ExecTarget::Mainnet) {
        return false;
    }
    let now = chrono::Utc::now().timestamp();
    crate::heap_future::on_heap(|| {
        crate::reliability::late_sends::before_limits(&ctx.indexer, &ctx.providers, key, now)
    })
    .await
}

/// A retry's newly required review is never covered by the earlier allow. The caller must
/// return to the normal proposal path; nothing is sent here.
pub(crate) fn retry_policy_gate(verdict: Option<&Verdict>) -> Result<()> {
    match verdict {
        None | Some(Verdict::Allow) => Ok(()),
        Some(Verdict::Deny {rule, explanation, remediation}) => Err(Error::PolicyDenied {
            rule: rule.clone(), explanation: explanation.clone(), remediation: remediation.clone(),
        }),
        Some(Verdict::NeedsReview {reason, ..}) => Err(Error::PolicyDenied {
            rule: "retry.requires_review".into(), explanation: reason.clone(),
            remediation: Some("Fresh policy requires review. Re-run the action to create that review; nothing was sent.".into()),
        }),
    }
}

pub async fn execute_with_policy(
    ctx: &PipelineCtx,
    machine: &str,
    call: &CallSpec,
    core: ExecuteArgsCore,
    stall: &crate::writes::timings::StallMarker,
) -> Result<ExecOutcome> {
    let run_on = crate::writes::RunOn::from_target(core.target);
    crate::writes::run_on::authorize(run_on, ctx.settings.mcp.dev_mode)?;
    let run_ctx = ctx.for_run(run_on)?;
    let res = crate::heap_future::on_heap(|| {
        execute_with_policy_inner(&run_ctx, machine, call, &core, stall)
    })
    .await;
    record_operation_outcome(&run_ctx, machine, &core, call, res.as_ref());
    if run_on == crate::writes::RunOn::Fork {
        close_rehearsal_row(&run_ctx, ctx, &core.idempotency_key);
    }
    res
}

async fn execute_with_policy_inner(
    ctx: &PipelineCtx,
    machine: &str,
    call: &CallSpec,
    core: &ExecuteArgsCore,
    stall: &crate::writes::timings::StallMarker,
) -> Result<ExecOutcome> {
    // Phase-level wall-clock timing, recorded on every run.
    let mut timings = crate::writes::timings::Timings::marked(stall.clone());
    // A retry of an action that already went through (or may be in flight) is answered from the
    // ledger before anything that can refuse it for a reason that no longer matters (expired
    // receipt, re-quote, setup check). No reservation or audit side effect runs first.
    // Keep it before the first wait: `execute_action` stops this call when its time is up, and a
    // repeat of a queued action must be answered even then. Its timeout answer looks only at the
    // row under this key, not at the one under the review's id.
    let request_digest = request_digest(call);
    if let Some(earlier) = earlier_answer(ctx, machine, core, &request_digest)? {
        return Ok(earlier);
    }
    if crate::writes::RunOn::from_target(core.target) != crate::writes::RunOn::Fork {
        refuse_top_up_too_early(ctx, machine, call).await?;
    }
    // A receipt that had already outlived its window when execute was called is refused, typed,
    // never silently replaced by execute's own fresh run. (A receipt that runs out while this
    // call works is still replaced; see `substitute_stale_receipt`.)
    expired_on_arrival(
        &ctx.settings.state_dir(),
        &core.sim_receipt,
        chrono::Utc::now().timestamp(),
    )?;
    let cfg = ctx.cfg(machine)?;
    let lib = ctx.lib(machine)?;
    // Resolve before anything else: pending confirmations store the resolved call; owner approval
    // re-quotes at approval time with the approved min_out as the floor.
    let resolved = crate::heap_future::on_heap(|| resolve_call(ctx, machine, cfg, call)).await?;
    let requote_note = resolved.requote;
    let claim = resolved.claim;
    let call = &resolved.call;
    let built = build_governed_call(ctx, machine, cfg, lib, call, claim.as_ref())?;
    timings.phase("revalidation");

    let from = ctx.operator.ok_or_else(|| {
        Error::Config("execution requires a configured signer (operator address unknown)".into())
    })?;

    // Setup preflight first: a verifiably-missing precondition (feed routes; bridge
    // encoder/route/recipient/loss-cap for raw sendOutBridgeTransfer) refuses typed with fix
    // instructions regardless of receipt state, since a call built against a missing precondition
    // can never obtain a valid sim receipt. Unverified checks proceed; the on-chain revert is the backstop.
    crate::heap_future::on_heap(|| crate::setup::preflight::gate(ctx, machine, cfg, lib, call))
        .await?;
    timings.phase("gate");

    // Receipt fail-fast before any fork work: a doomed execute (no sim receipt / receipt for
    // different params) must refuse typed here, never after spawning a fork. Swaps are exempt at
    // this stage: resolve_call may have re-quoted, which changes the call key; their receipt is
    // checked authoritatively at execute time.
    if !matches!(call, CallSpec::Swap { .. }) {
        ctx.receipts.peek(
            &core.sim_receipt,
            crate::writes::build::call_key(&cfg.chain, machine, from, &built),
        )?;
    }

    // Fresh facts sim (cheap eth_call; its receipt is ignored, the caller's receipt gates signing).
    // Flow-evidence backend: policy needs balance deltas, which eth_call sims cannot provide for
    // empty-accounting machines.
    // Refuse before the facts sim, not after, so the agent is not shown a fictional simulation and
    // then given a late refusal. The sim itself would also refuse (fresh_endpoint's structural
    // guard), but this gives the operator the actionable message.
    if matches!(core.target, ExecTarget::Mainnet) {
        let chain = &cfg.chain;
        let dev_writes = ctx.forks.dev_writes(chain);
        if crate::writes::execute::dev_contamination(
            ctx.settings.dev_rpc_urls.contains_key(chain),
            dev_writes,
        )
        .is_some()
        {
            let cause = if ctx.settings.dev_rpc_urls.contains_key(chain) {
                format!(
                    "`dev_rpc_urls.{chain}` is configured and every facts sim on this chain resolves to it"
                )
            } else {
                format!(
                    "this chain's warm fork has taken {dev_writes} dev execution(s), so it no longer re-anchors"
                )
            };
            return Err(Error::Config(format!(
                "refusing a MAINNET action on chain `{chain}` BEFORE simulating it: {cause}. Any \
                 answer would describe dev state while the transaction goes to the live chain. \
                 Restart the MCP server for a clean fork (dev-write marks are in-memory), remove \
                 `dev_rpc_urls.{chain}` for mainnet operation, or configure [tenderly] as the \
                 facts-sim backend."
            )));
        }
    }

    // Fleet-wide and cross-process: another action cannot evaluate the same daily/cadence
    // headroom before this one durably reserves its share.
    let _policy_gate = lock_policy_budget(ctx).await?;
    let mut facts_sim = crate::heap_future::on_heap(|| {
        simulate(
            machine,
            cfg,
            &built,
            from,
            facts_backend(ctx, &cfg.chain),
            &ctx.providers,
            &ctx.forks,
            &ctx.receipts,
            &ctx.settings,
            ctx.tenderly.as_ref(),
            core.target,
        )
    })
    .await?;

    if !facts_sim.success {
        let refusal = crate::heap_future::on_heap(|| {
            explain_failed_step_with_limits(ctx, machine, cfg, call, facts_sim.error.as_mut())
        })
        .await;
        return Err(execute_time_failure(
            call,
            with_refusal(sim_failed_error(facts_sim.error.as_ref()), refusal),
        ));
    }
    timings.phase("fork_execution");
    let mut policy = crate::heap_future::on_heap(|| {
        execution_policy(
            ctx,
            machine,
            cfg,
            call,
            &built,
            &facts_sim,
            matches!(core.target, ExecTarget::Dev),
        )
    })
    .await?;
    if late_sends_changed_limits(ctx, policy.as_ref(), core.target, &core.idempotency_key).await {
        policy = crate::heap_future::on_heap(|| {
            execution_policy(ctx, machine, cfg, call, &built, &facts_sim, false)
        })
        .await?;
    }
    // The transfer preflight, with the before-balances the later Core read is judged against.
    let mut transfer_plan =
        crate::heap_future::on_heap(|| core_transfer::gather(ctx, machine, cfg, call, &facts_sim))
            .await?;
    timings.phase("policy");
    if let Some(policy) = &policy {
        match &policy.verdict {
            Verdict::Deny {
                rule,
                explanation,
                remediation,
            } => {
                ctx.audit.record(
                    "execute_action",
                    machine,
                    core.target.label(),
                    AuditOutcome::Refused,
                    &built.summary_json,
                    None,
                    None,
                    None,
                    Some(&format!("policy denied [{}]: {}", rule, explanation)),
                );
                return Err(Error::PolicyDenied {
                    rule: rule.clone(),
                    explanation: explanation.clone(),
                    remediation: remediation.clone(),
                });
            }
            Verdict::NeedsReview { mode, reason } => {
                let now = chrono::Utc::now().timestamp();
                let mut seed = built.summary_json.clone().into_bytes();
                seed.extend_from_slice(machine.as_bytes());
                // Microseconds + a process-wide sequence: identical calls queued in the same second still get distinct ids.
                seed.extend_from_slice(&chrono::Utc::now().timestamp_micros().to_be_bytes());
                seed.extend_from_slice(&next_id_nonce().to_be_bytes());
                // Policy review must retain the original protected operation ID: run_confirmed uses pending.id
                // for both budget and send dedupe.
                let protected = crate::writes::protection_budget::restricted(&core.idempotency_key)
                    || crate::tools::subscription_checkout_tools::restricted(&core.idempotency_key);
                let id = pending_review_id(
                    ctx,
                    machine,
                    cfg,
                    &built,
                    core,
                    format!("pc_{:x}", keccak256(&seed)),
                )?;

                // Review timing by mode: a veto_window item auto-executes at resolve_after (quiet hours pause
                // the clock) unless an objection is recorded first; an explicit_approval item only executes on
                // a recorded approval and expires at window_s × expiry_multiplier. Timing comes from the
                // governing mandate (the signed `[global.review]` under G1). A NeedsReview verdict is itself
                // derived from a review rail, so if the governing mandate defines none, refuse rather than
                // invent a window the owner never signed.
                let review = match governing_review(ctx, machine, &facts_sim.operating_mode) {
                    Some(r) => r,
                    None => {
                        return Err(Error::Internal(eyre::eyre!(
                            "action needs review but the mandate governing `{machine}` defines no \
                         review rail — refusing to schedule against an invented window"
                        )));
                    }
                };
                let tz_offset_s = chrono::Local::now().offset().local_minus_utc() as i64;
                let (resolve_after, expires_unix) =
                    schedule_review(now, *mode, &review, tz_offset_s);

                let pending = PendingConfirmation {
                    id: id.clone(),
                    machine: machine.to_string(),
                    call_spec_json: serde_json::to_string(call).unwrap_or_default(),
                    summary_json: built.summary_json.clone(),
                    sim_json: serde_json::to_string(&facts_sim).unwrap_or_default(),
                    reason: reason.clone(),
                    initiator: core.initiator.clone(),
                    created_unix: now,
                    expires_unix,
                    status: "pending".into(),
                    result_json: None,
                    mode: mode.label().to_string(),
                    resolve_after,
                    // The review remembers where the caller asked to execute; approval must not silently reroute to a dev fork.
                    target: core.target.label().to_string(),
                };
                if !protected {
                    // The same request sent twice at once: the second one gets the first's review.
                    let there = {
                        let guard = ctx.indexer.lock().unwrap();
                        let there = guard.insert_pending_for_key(
                            &pending,
                            &core.idempotency_key,
                            &request_digest,
                        )?;
                        if there.is_none() {
                            close_refused_attempt(&guard, &core.idempotency_key, now);
                        }
                        there
                    };
                    if let Some((review, asked)) = there {
                        return repeat_of_queued(
                            ctx,
                            machine,
                            core,
                            &request_digest,
                            &review,
                            &asked,
                        );
                    }
                }
                let (pending, inserted) = if protected {
                    preserve_pending_review(&ctx.indexer, pending, protected)?
                } else {
                    (pending, true)
                };
                if !inserted {
                    return Ok(ExecOutcome::PendingConfirmation {
                        pending_id: pending.id,
                        reason: format!("Existing protected review is {}: {}", pending.status, pending.reason),
                        approve_hint: "Check this exact saved review and operation; its original schedule and outcome were retained.".into(),
                    });
                }
                let _ = ctx
                    .indexer
                    .lock()
                    .unwrap()
                    .insert_event(&crate::indexer::EventRow {
                        machine: machine.to_string(),
                        block: 0,
                        tx_hash: format!("review:{id}"),
                        log_index: 0,
                        kind: "ReviewCreated".into(),
                        initiator: core.initiator.clone(),
                        payload_json: serde_json::json!({
                            "pending_id": id, "mode": mode.label(), "reason": reason,
                            "resolve_after": resolve_after, "expires_unix": expires_unix,
                        })
                        .to_string(),
                        ts_unix: Some(now),
                    });
                ctx.audit.record(
                    "execute_action",
                    machine,
                    core.target.label(),
                    AuditOutcome::ConfirmationQueued,
                    &serde_json::json!({
                        "pending_id": id, "mode": mode.label(), "reason": reason,
                        "resolve_after": resolve_after, "call": built.summary_json,
                    })
                    .to_string(),
                    None,
                    None,
                    None,
                    None,
                );
                let approve_hint = review_hint(*mode, resolve_after, &core.target);
                return Ok(ExecOutcome::PendingConfirmation {
                    pending_id: id,
                    reason: reason.clone(),
                    approve_hint,
                });
            }
            Verdict::Allow => {}
        }
    }

    // Freshness before any budget is held. A receipt for this exact call that merely outlived its
    // window is replaced by the facts simulation's own fresh receipt; anything else is left for
    // execute's authoritative check.
    let receipt_key = crate::writes::build::call_key(&cfg.chain, machine, from, &built);
    let window = crate::writes::receipt_window::check(
        &ctx.settings.state_dir(),
        &core.sim_receipt,
        chrono::Utc::now().timestamp(),
    );
    let same_call = ctx.receipts.peek(&core.sim_receipt, receipt_key).is_ok();
    let refreshed;
    let core = if substitute_stale_receipt(&window, same_call) {
        // Spend the expired id so it can never authorize anything later.
        let _ = ctx
            .receipts
            .verify_and_consume(&core.sim_receipt, receipt_key, 0);
        refreshed = core.with_receipt(&facts_sim.sim_receipt.id);
        &refreshed
    } else {
        core
    };
    // R1: no order placed before this moment is this send's (`core_order_sent`).
    let mut sent_from_ms = now_unix_ms();
    let sent = match crate::heap_future::on_heap(|| {
        run_execute(
            ctx,
            machine,
            cfg,
            lib,
            &built,
            core,
            policy.as_ref(),
            &facts_sim.operating_mode,
            facts_sim.gas_budget.as_ref(),
            Some(request_digest.as_str()),
            core_perp::only_closes(cfg, &built, &facts_sim),
        )
    })
    .await
    {
        Err(crate::Error::SimulationStale { .. } | crate::Error::SimulationExpired { .. }) => {
            // verify_and_consume already removed the stale id. Re-simulate once, then execute again with
            // the same idempotency key and the new sim_receipt.
            let mut fresh_sim = crate::heap_future::on_heap(|| {
                simulate(
                    machine,
                    cfg,
                    &built,
                    from,
                    SimBackend::Fork,
                    &ctx.providers,
                    &ctx.forks,
                    &ctx.receipts,
                    &ctx.settings,
                    ctx.tenderly.as_ref(),
                    core.target,
                )
            })
            .await?;
            if !fresh_sim.success {
                let refusal = crate::heap_future::on_heap(|| {
                    explain_failed_step_with_limits(
                        ctx,
                        machine,
                        cfg,
                        call,
                        fresh_sim.error.as_mut(),
                    )
                })
                .await;
                return Err(execute_time_failure(
                    call,
                    with_refusal(sim_failed_error(fresh_sim.error.as_ref()), refusal),
                ));
            }
            // Typed authorization for the exact built call, never the advisory simulation JSON (which can
            // contain policy.error on sim success).
            let fresh_policy = crate::heap_future::on_heap(|| {
                execution_policy(
                    ctx,
                    machine,
                    cfg,
                    call,
                    &built,
                    &fresh_sim,
                    matches!(core.target, ExecTarget::Dev),
                )
            })
            .await?;
            retry_policy_gate(fresh_policy.as_ref().map(|p| &p.verdict))?;
            facts_sim = fresh_sim;
            policy = fresh_policy;
            transfer_plan = crate::heap_future::on_heap(|| {
                core_transfer::gather(ctx, machine, cfg, call, &facts_sim)
            })
            .await?;
            sent_from_ms = now_unix_ms();
            let retried = core.with_receipt(&facts_sim.sim_receipt.id);
            crate::heap_future::on_heap(|| {
                run_execute(
                    ctx,
                    machine,
                    cfg,
                    lib,
                    &built,
                    &retried,
                    policy.as_ref(),
                    &facts_sim.operating_mode,
                    facts_sim.gas_budget.as_ref(),
                    Some(request_digest.as_str()),
                    core_perp::only_closes(cfg, &built, &facts_sim),
                )
            })
            .await
        }
        other => other,
    };
    // R1: a send whose own answer was lost has no execution row, only its `send_unconfirmed`
    // operation: what it sent goes there, so its order is Orbit's while the outcome is settled.
    if let Err(Error::BroadcastUnknown(_)) = &sent {
        persist_lost_answer_order(
            &ctx.indexer,
            facts_sim.core_writer.as_ref(),
            cfg.safe,
            &core.idempotency_key,
            sent_from_ms,
        );
    }
    let result = sent?;
    // Budget lifecycle: charges follow the tx outcome. success → charge; dropped → charge
    // conservatively (the tx may still mine; event-sync reconciliation releases it if it never
    // does); reverted → no charge, recorded as a reconciliation event.
    match result.status.as_str() {
        "reverted" => {
            let _ = ctx
                .indexer
                .lock()
                .unwrap()
                .insert_event(&crate::indexer::EventRow {
                    machine: machine.to_string(),
                    // A reverted send may genuinely have no block. `0` is a real block number, so it cannot double
                    // as "unknown" on a ledger row; `u64::MAX` is not a block any chain will reach and reads as
                    // unmined. The row is keyed by tx_hash, not by block.
                    block: result.block.unwrap_or(u64::MAX),
                    tx_hash: result
                        .tx_hash
                        .clone()
                        .unwrap_or_else(|| format!("budget:{}", core.idempotency_key)),
                    log_index: u64::MAX - 1,
                    kind: "BudgetReconciled".into(),
                    initiator: core.initiator.clone(),
                    payload_json: serde_json::json!({
                        "action": "not_charged",
                        "reason": "transaction reverted at execution",
                        "ref_id": core.idempotency_key,
                    })
                    .to_string(),
                    ts_unix: Some(chrono::Utc::now().timestamp()),
                });
        }
        _ if policy.is_none() => {
            crate::heap_future::on_heap(|| {
                record_spend_if_deployment(
                    ctx,
                    machine,
                    cfg,
                    call,
                    &built,
                    &facts_sim,
                    policy.as_ref().and_then(|p| p.core_order_notional_raw),
                    &core.idempotency_key,
                    matches!(core.target, ExecTarget::Dev),
                )
            })
            .await;
        }
        _ => {} // governed spends were reserved from the authorization facts
    }
    let mut result = result;
    // A HyperCore order that executed on HyperEVM is enqueued on Core, never filled by this
    // receipt. The result says so in its own block.
    if let Some(block) = core_order_block(facts_sim.core_writer.as_ref(), cfg.safe, &result.status)
    {
        result.core_order = Some(block);
    }
    // R1: a send whose outcome isn't known yet keeps what it sent, so its order is Orbit's while
    // the outcome is settled.
    if let Some(sent) = core_order_sent(
        facts_sim.core_writer.as_ref(),
        cfg.safe,
        &result.status,
        sent_from_ms,
    ) {
        persist_core_order_sent(&ctx.indexer.lock().unwrap(), &result.idempotency_key, &sent);
    }
    let core_headline = confirm_on_core(
        ctx,
        machine,
        cfg,
        call,
        core.target,
        transfer_plan.as_ref(),
        &mut result,
    )
    .await;
    if let Some(note) = requote_note {
        let mut n = result.notes.take().unwrap_or_else(|| serde_json::json!({}));
        n["requote"] = serde_json::json!(note);
        result.notes = Some(n);
    }
    // Circuit breaker: record this action's realized-loss observation (best-effort; never fails the execution).
    crate::heap_future::on_heap(|| {
        breaker::record_observation(ctx, machine, cfg, &result, &facts_sim)
    })
    .await;
    // The headline follows Core, and the ledger keeps the Core block so list_executions (and a
    // same-key replay) can finish the check.
    if let Some(headline) = core_headline {
        result.status = headline.to_owned();
        persist_core_transfer(ctx, &result);
    }
    // The order block goes into the ledger too: the order check (`hl_monitor`) and the order-slot
    // check read what Orbit sent from the stored row, never from this reply.
    if result.core_order.is_some() {
        persist_core_order(&ctx.indexer.lock().unwrap(), &result);
    }
    timings.phase("accounting_refresh");
    result.timings = Some(timings.json());
    Ok(ExecOutcome::Executed(result))
}

/// A withdraw is EVM-confirmed and Core-pending until Core says otherwise; a deposit says what
/// the next withdraw will need. The top-level status is "success" only once HyperCore shows the
/// move: execute reads Core within the existing post-broadcast re-ask budget; a move not seen
/// by then is "sent_waiting_for_hyperliquid".
///
/// Both paths that send call it (`execute_with_policy` and an approved review, `run_confirmed`).
/// Returns that top-level status when the call moved money on Core; the caller applies it after the
/// steps that read the EVM result. It only reads: nothing is ever sent again from here.
async fn confirm_on_core(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    call: &CallSpec,
    target: ExecTarget,
    transfer_plan: Option<&core_transfer::TransferPlan>,
    result: &mut ExecutionResult,
) -> Option<&'static str> {
    let mut core_headline: Option<&'static str> = None;
    // Noted before Hyperliquid is asked, and also while the outcome is open: a balance read before
    // this move is never added to one read after it.
    if !matches!(target, ExecTarget::Dev)
        && !matches!(result.status.as_str(), "reverted" | "dropped")
        && transfer_plan.map_or_else(
            || core_transfer::is_perp_deposit(ctx, machine, call),
            |p| matches!(p.kind, core_transfer::TransferKind::WithdrawToEvm { .. }),
        )
    {
        crate::reads::hypercore_holdings::note_move(
            &ctx.indexer,
            cfg.safe,
            chrono::Utc::now().timestamp(),
        );
    }
    if result.status == "success" {
        if let Some(plan) = transfer_plan {
            let sent = core_transfer::sent_block(plan);
            let sent_unix = chrono::Utc::now().timestamp();
            // On record before the wait: a run cut short in it reads as sent and waiting, not done.
            let mut waiting = result.clone();
            waiting.status = core_transfer::SENT_WAITING_FOR_HYPERLIQUID.into();
            waiting.core_transfer = Some(sent.clone());
            persist_core_transfer(ctx, &waiting);
            // A test fork never runs HyperCore: nothing to wait for.
            let attempts = if matches!(target, ExecTarget::Dev) {
                0
            } else {
                crate::broadcast_outcome::RECONCILE_ATTEMPTS
            };
            let block = if attempts == 0 {
                core_transfer::confirm_after_send(
                    &sent,
                    sent_unix,
                    1,
                    Default::default(),
                    || async { None },
                )
                .await
            } else if matches!(plan.kind, core_transfer::TransferKind::DexMove { .. }) {
                // A move between the Safe's own perp dexes shows in its Hyperliquid ledger, not on
                // spot.
                let safe = cfg.safe;
                let record = sent.clone();
                let group = core_transfer::send_group_in(
                    &ctx.indexer.lock().unwrap(),
                    machine,
                    &result.idempotency_key,
                    &sent,
                    sent_unix,
                );
                crate::heap_future::on_heap(|| {
                    core_transfer::confirm_dex_move_after_send(
                        &sent,
                        sent_unix,
                        attempts,
                        crate::broadcast_outcome::RECONCILE_DELAY,
                        move || {
                            let (record, group) = (record.clone(), group.clone());
                            async move {
                                core_transfer::read_dex_move_ledger(safe, &record, group).await
                            }
                        },
                    )
                })
                .await
            } else {
                let safe = cfg.safe;
                crate::heap_future::on_heap(|| {
                    core_transfer::confirm_after_send(
                        &sent,
                        sent_unix,
                        attempts,
                        crate::broadcast_outcome::RECONCILE_DELAY,
                        move || async move {
                            crate::reads::hypercore::safe_core_spot(safe).await.map(
                                |(usdc, hype, observed_at_ms)| core_transfer::CoreSpot {
                                    usdc,
                                    hype,
                                    observed_at_ms,
                                },
                            )
                        },
                    )
                })
                .await
            };
            core_headline = Some(core_transfer::headline_status(&block));
            result.core_transfer = Some(block);
            // A withdraw or class transfer is not an order and carries no order block. The spot buy is an
            // order and keeps its block (its cloid resolves fills).
            if !core_transfer::keeps_order_block(&plan.kind) {
                result.core_order = None;
            }
        } else if core_transfer::is_perp_deposit(ctx, machine, call) {
            let hype = crate::reads::hypercore::safe_core_spot(cfg.safe)
                .await
                .map(|(_, hype, _)| hype);
            result.core_transfer = Some(serde_json::json!({
                "kind": "deposit",
                "execution": "evm_confirmed",
                "status_line": core_transfer::deposit_line(hype.as_deref()),
                "activity_detail": "Deposited to perp on HyperEVM",
            }));
        }
    }
    core_headline
}

/// Write the Core transfer block and the Core-aware status into the stored result. The ledger's
/// own `status` column stays the EVM fact ("success"), which reconciliation and budgets read; best effort.
fn persist_core_transfer(ctx: &PipelineCtx, result: &ExecutionResult) {
    let indexer = ctx.indexer.lock().unwrap();
    let Ok(Some(row)) = indexer.get_execution(&result.idempotency_key) else {
        return;
    };
    let Ok(mut stored) = serde_json::from_str::<serde_json::Value>(&row.result_json) else {
        return;
    };
    stored["status"] = serde_json::json!(result.status);
    stored["core_transfer"] = serde_json::json!(result.core_transfer);
    if let Ok(text) = serde_json::to_string(&stored) {
        let _ = indexer.set_execution_result_json(&result.idempotency_key, &text);
    }
}

/// Write the Core order block (what Orbit sent: client id, market, side, size, limit price) into
/// the stored result. The row is written before the block is known; without it the order check
/// can't tell Orbit's own orders from someone else's. Best effort.
/// The order block of a HyperCore order that executed on HyperEVM: enqueued on Core, never filled
/// by its receipt. Only for a successful send whose CoreWriter actions were read in full. Both
/// paths that send (`execute_with_policy` and an approved review, `run_confirmed`) record it
/// (guard: `every_path_that_sends_records_the_core_order`).
pub(crate) fn core_order_block(
    core_writer: Option<&crate::writes::corewriter::CoreWriterEvidence>,
    safe: Address,
    status: &str,
) -> Option<serde_json::Value> {
    (core_writer.is_some_and(|e| e.complete && !e.actions.is_empty()) && status == "success")
        .then(|| crate::pipeline::core_perp::enqueued_block(core_writer, safe))
}

/// R1: what a HyperCore send whose outcome isn't known yet sent (`core_order_sent` in its stored
/// row): the order as the block records it, and `sent_from_ms`, a moment just before signing (no
/// order placed earlier is this send's). The order check claims with it provisionally until the
/// row settles (`hl_monitor::module_sends`); the block itself is written only for a success.
pub(crate) fn core_order_sent(
    core_writer: Option<&crate::writes::corewriter::CoreWriterEvidence>,
    safe: Address,
    status: &str,
    sent_from_ms: u64,
) -> Option<serde_json::Value> {
    if !crate::broadcast_outcome::is_unresolved_exec_status(status)
        || !core_writer.is_some_and(|e| e.complete && !e.actions.is_empty())
    {
        return None;
    }
    let order = crate::pipeline::core_perp::enqueued_block(core_writer, safe)
        .get("order")?
        .clone();
    Some(serde_json::json!({"order": order, "sent_from_ms": sent_from_ms}))
}

/// Write `core_order_sent` into the stored row, and nothing else.
pub(crate) fn persist_core_order_sent(indexer: &IndexerStore, key: &str, sent: &serde_json::Value) {
    let Ok(Some(row)) = indexer.get_execution(key) else {
        return;
    };
    let Ok(mut stored) = serde_json::from_str::<serde_json::Value>(&row.result_json) else {
        return;
    };
    stored["core_order_sent"] = sent.clone();
    if let Ok(text) = serde_json::to_string(&stored) {
        let _ = indexer.set_execution_result_json(key, &text);
    }
}

/// R1: a HyperCore send whose own answer was lost (`send_transaction` gave no usable response, so
/// no execution row exists) keeps what it sent as `core_order_sent` in its operation row's detail;
/// the order check claims from it provisionally ([`crate::hl_monitor::operation_sends`]). Written
/// only over the row as read (compare-and-set), so a reconcile resolving it meanwhile wins.
pub(crate) fn persist_lost_answer_order(
    indexer: &std::sync::Mutex<IndexerStore>,
    core_writer: Option<&crate::writes::corewriter::CoreWriterEvidence>,
    safe: Address,
    key: &str,
    sent_from_ms: u64,
) {
    let Some(sent) = core_order_sent(
        core_writer,
        safe,
        crate::broadcast_outcome::exec_status::UNKNOWN_BROADCAST,
        sent_from_ms,
    ) else {
        return;
    };
    // Right after a send whose outcome is unknown: a poisoned lock warns, never panics.
    let noted = match indexer.lock() {
        Ok(store) => note_lost_answer_order(&store, key, sent),
        Err(_) => false,
    };
    if !noted {
        tracing::warn!(op = %key, "the lost send's order could not be noted on its operation row");
    }
}

/// [`persist_lost_answer_order`]'s write: `sent` into the open operation row's detail, nothing
/// else. False when the row is missing, settled, not an object, or changed meanwhile.
pub(crate) fn note_lost_answer_order(
    store: &IndexerStore,
    key: &str,
    sent: serde_json::Value,
) -> bool {
    let Ok(Some(old)) = store.get_operation(key) else {
        return false;
    };
    if !lost_answer_status(&old.status) || old.tx_hash.is_some() {
        return false;
    }
    let Ok(serde_json::Value::Object(mut detail)) =
        serde_json::from_str::<serde_json::Value>(&old.detail_json)
    else {
        return false;
    };
    detail.insert("core_order_sent".into(), sent);
    let new = crate::indexer::store::OperationRow {
        detail_json: serde_json::Value::Object(detail).to_string(),
        ..old.clone()
    };
    matches!(store.replace_operation_if_unchanged(&old, &new), Ok(true))
}

pub(crate) use crate::reliability::lost_answer_status;

pub(crate) fn now_unix_ms() -> u64 {
    crate::reads::hypercore::now()
}

pub(crate) fn persist_core_order(indexer: &IndexerStore, result: &ExecutionResult) {
    let Ok(Some(row)) = indexer.get_execution(&result.idempotency_key) else {
        return;
    };
    let Ok(mut stored) = serde_json::from_str::<serde_json::Value>(&row.result_json) else {
        return;
    };
    stored["core_order"] = serde_json::json!(result.core_order);
    if let Ok(text) = serde_json::to_string(&stored) {
        let _ = indexer.set_execution_result_json(&result.idempotency_key, &text);
    }
}

/// Identity of the request a key was first used for. The requested call, not the resolved one:
/// a swap re-quotes, and the retry asks for the same thing.
pub(crate) fn request_digest(call: &CallSpec) -> String {
    let bytes = serde_json::to_vec(call).unwrap_or_default();
    format!("{:x}", alloy::primitives::keccak256(bytes))
}

fn key_reused() -> Error {
    // The caller's input, not Orbit's configuration.
    Error::InputRefused {
        code: "idempotency_key_reused",
        message: "This request key was already used for a different action. Nothing was sent; use a new key for this one."
            .into(),
    }
}

/// The key's action ran, or may have, and this request isn't word for word the same. It can still be
/// the same action: a swap asked for again has a new quote.
fn key_already_ran() -> Error {
    Error::InputRefused {
        code: "idempotency_key_reused",
        message: "An action already ran under this key. Nothing was sent by this call. If this is \
                  the same action, don't send it again; check the position or balance. Use a new \
                  key only if the user wants a second, different action."
            .into(),
    }
}

/// Whether it is certain that nothing of review `id` reaches the chain any more: it ended before any
/// send, the network can no longer take the send, or it undid it. `closed`: the review's own status
/// says that it ended before any send, which counts only when no row speaks of one.
fn is_over_for_good(ctx: &PipelineCtx, id: &str, closed: bool) -> Result<bool> {
    use crate::reliability::{first_send, status as st};
    let store = ctx.indexer.lock().unwrap();
    let ran = store.get_execution(id)?;
    if ran.as_ref().is_some_and(|row| row.status == "reverted") {
        return Ok(true);
    }
    Ok(match store.get_operation(id)? {
        Some(op) => {
            let decided = matches!(
                op.status.as_str(),
                st::REVERTED | st::CANCELLED | st::NOT_EXECUTED_ATTESTED
            );
            // Any other status proves nothing: `not_on_chain` can still turn up, and
            // `rpc_unavailable` can't tell whether a send went out.
            (decided && first_send::of(&op).is_none()) || store.can_no_longer_arrive(id)
        }
        None => ran.is_none() && closed,
    })
}

/// The refusal for a request that differs from the one queued under its key. While that one can
/// still run or arrive, a new key would send the same action twice.
fn other_request_under_key(ctx: &PipelineCtx, review: &PendingConfirmation) -> Result<Error> {
    let sent = ctx.indexer.lock().unwrap().sent_review(&review.id)?;
    let status = sent.map_or(review.status.as_str(), |s| s.status);
    let lapsed = review.expires_unix < chrono::Utc::now().timestamp();
    Ok(match status {
        "executed" => key_already_ran(),
        "pending" if lapsed => key_reused(),
        "failed" | "expired" | "objected" | "rejected" | "dropped"
            if is_over_for_good(ctx, &review.id, status != "dropped")? =>
        {
            key_reused()
        }
        _ => Error::InputRefused {
            code: "queued_action_open",
            message: format!(
                "An action is already queued under this key as `{}` and is still open. Nothing was \
                 sent by this call. If this is the same action, don't send it under a new key: both \
                 could run. Look it up with get_confirmation and this pending_id. Use a new key only \
                 if the user wants a second, different action.",
                review.id
            ),
        },
    })
}

/// The answer to a repeat of an action that was queued for approval or a waiting period: the
/// review that is already there, or what became of it. Never a second one.
fn repeat_of_queued(
    ctx: &PipelineCtx,
    machine: &str,
    core: &ExecuteArgsCore,
    digest: &str,
    review: &PendingConfirmation,
    asked: &str,
) -> Result<ExecOutcome> {
    if review.machine != machine || review.target != core.target.label() {
        return Err(key_reused());
    }
    if asked != digest {
        return Err(other_request_under_key(ctx, review)?);
    }
    // It ran: its own record answers, under the review's id.
    let ran = ctx.indexer.lock().unwrap().get_execution(&review.id)?;
    if let Some(row) = ran {
        let mut result: ExecutionResult = serde_json::from_str(&row.result_json).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("stored execution result corrupt: {}", e))
            ))
        })?;
        result.duplicate = true;
        return Ok(ExecOutcome::Executed(result));
    }
    if let Some((tx, status)) = crate::writes::execute::already_broadcast(&ctx.indexer, &review.id)?
    {
        return Err(crate::writes::execute::in_flight_refusal(
            &review.id,
            tx.as_deref(),
            &status,
        ));
    }
    let id = &review.id;
    let lapsed = review.expires_unix < chrono::Utc::now().timestamp();
    let over = |what: &str| Error::InputRefused {
        code: "queued_action_closed",
        message: format!(
            "This action was queued as `{id}` and {what}. Nothing was sent by this call. If the \
             user still wants it, prepare it again with a new idempotency key."
        ),
    };
    match review.status.as_str() {
        "pending" if !lapsed => Ok(ExecOutcome::PendingConfirmation {
            pending_id: id.clone(),
            reason: format!("already queued, not queued again: {}", review.reason),
            approve_hint: review_hint(
                match review.mode.as_str() {
                    "veto_window" => crate::policy::mandate::ReviewMode::VetoWindow,
                    _ => crate::policy::mandate::ReviewMode::ExplicitApproval,
                },
                review.resolve_after,
                &core.target,
            ),
        }),
        "pending" | "expired" if is_over_for_good(ctx, id, true)? => {
            Err(over("it ran out of time before it was approved"))
        }
        "objected" | "rejected" if is_over_for_good(ctx, id, true)? => {
            Err(over("the user said no to it"))
        }
        "executing" => Err(Error::InputRefused {
            code: "queued_action_running",
            message: format!(
                "This action was queued as `{id}` and is being run right now. It isn't queued \
                 again. Look it up with get_confirmation and this pending_id."
            ),
        }),
        "failed" if is_over_for_good(ctx, id, true)? => {
            Err(over("it failed; get_confirmation says why"))
        }
        "dropped" if is_over_for_good(ctx, id, false)? => Err(over("the network never took it")),
        _ => Err(Error::InputRefused {
            code: "queued_action_unresolved",
            message: format!(
                "This action was queued as `{id}` and may have been sent. Don't send it again under \
                 a new key. Look it up with get_confirmation and this pending_id, and check the \
                 position or balance."
            ),
        }),
    }
}

/// What the ledger already says about this key, if anything. Same two reads `writes::execute`
/// makes first (the authoritative copy stays there, under the send lock), run on this run's own
/// ledger so a practice result never answers a live retry.
fn earlier_answer(
    ctx: &PipelineCtx,
    machine: &str,
    core: &ExecuteArgsCore,
    digest: &str,
) -> Result<Option<ExecOutcome>> {
    let row = ctx
        .indexer
        .lock()
        .unwrap()
        .get_execution(&core.idempotency_key)?;
    if let Some(row) = row {
        let ran = crate::writes::run_on::recorded(&row.result_json);
        let asked = crate::writes::RunOn::from_target(core.target);
        if row.machine != machine || ran.is_some_and(|r| r != asked) {
            return Err(key_reused());
        }
        let stored: serde_json::Value = serde_json::from_str(&row.result_json).unwrap_or_default();
        if stored
            .get(crate::writes::execute::REQUEST_DIGEST_KEY)
            .and_then(|d| d.as_str())
            .is_some_and(|d| d != digest)
        {
            return Err(if row.status == "reverted" {
                key_reused()
            } else {
                key_already_ran()
            });
        }
        let mut result: ExecutionResult = serde_json::from_str(&row.result_json).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("stored execution result corrupt: {}", e))
            ))
        })?;
        result.duplicate = true;
        return Ok(Some(ExecOutcome::Executed(result)));
    }
    let queued = ctx
        .indexer
        .lock()
        .unwrap()
        .pending_by_agent_key(&core.idempotency_key)?;
    if let Some((review, asked)) = queued {
        return repeat_of_queued(ctx, machine, core, digest, &review, &asked).map(Some);
    }
    if let Some((tx, status)) =
        crate::writes::execute::already_broadcast(&ctx.indexer, &core.idempotency_key)?
    {
        return Err(crate::writes::execute::in_flight_refusal(
            &core.idempotency_key,
            tx.as_deref(),
            &status,
        ));
    }
    Ok(None)
}

/// Where a replayed (duplicate) result actually ran: the stored row's own record, else the
/// ledger it was read from. Never the replay's requested target.
pub fn replay_ran_on(
    ctx: &PipelineCtx,
    requested: crate::writes::RunOn,
    key: &str,
) -> crate::writes::RunOn {
    use crate::writes::RunOn;
    // An unopened practice ledger is its own file (the boot check refuses a live index that names
    // it), so it counts as separate.
    let rehearsal = ctx.rehearsal.opened();
    let separate = !rehearsal
        .as_ref()
        .is_some_and(|r| Arc::ptr_eq(r, &ctx.indexer));
    let (store, ledger_says) = match (requested, separate) {
        (RunOn::Fork, true) => match rehearsal {
            Some(r) => (r, RunOn::Fork),
            None => return requested,
        },
        (_, true) => (ctx.indexer.clone(), RunOn::Live),
        (_, false) => (ctx.indexer.clone(), requested),
    };
    match store.lock().unwrap().get_execution(key) {
        Ok(Some(row)) => crate::writes::run_on::recorded(&row.result_json).unwrap_or(ledger_says),
        _ => requested,
    }
}

/// A practice run is recorded as a terminal rehearsal, only when the rehearsal ledger is its
/// own store; a harness that shares one store for both keeps observing the ordinary rows.
pub(crate) fn close_rehearsal_row(ctx: &PipelineCtx, live: &PipelineCtx, op_id: &str) {
    if Arc::ptr_eq(&ctx.indexer, &live.indexer) {
        return;
    }
    let store = ctx.indexer.lock().unwrap();
    if let Ok(Some(mut row)) = store.get_operation(op_id)
        && !crate::reliability::is_closed(&row.status)
    {
        row.status = crate::reliability::status::DEV_COMPLETED.into();
        row.reason = Some(crate::writes::run_on::PRACTICE_RUN_LINE.into());
        row.remediation = None;
        row.updated_unix = chrono::Utc::now().timestamp();
        let _ = store.record_operation(&row);
    }
}

/// Durably record the terminal status of one attempted execution (see execute_with_policy).
/// Best-effort: a ledger write never fails the operation. Keyed by idempotency_key (same
/// identity as the executions row) so a reconcile/update overwrites in place.
pub(crate) fn record_operation_outcome(
    ctx: &PipelineCtx,
    machine: &str,
    core: &ExecuteArgsCore,
    call: &CallSpec,
    res: std::result::Result<&ExecOutcome, &crate::error::Error>,
) {
    use crate::reliability::status as st;
    let now = chrono::Utc::now().timestamp();
    // One table, shared with the pre-receipt writer in writes::execute.
    let kind = crate::reliability::operation_kind(crate::writes::build::label_for(call));

    // A duplicate replay returns the original result: the tx already happened and its op row was
    // recorded on the first pass. Re-recording it here would rewrite a row the resolver may have
    // since advanced (e.g. a bridge flipped to `executed`/Credited) back to `pending`/`Sent`, a
    // permanent NAV double-count. A replay must never touch the ledger.
    if let Ok(ExecOutcome::Executed(r)) = res
        && r.duplicate
    {
        tracing::debug!(
            op = %core.idempotency_key,
            "duplicate execution replay — op row already recorded on the original pass; not rewriting"
        );
        return;
    }

    // A package-declared request-then-collect exit (`async_actions`). Both execution paths that
    // reach a terminal outcome (the agent's `execute_with_policy` and the owner-approved review
    // path) call this function. Mainnet only: a test-fork execution never touches the real Safe's record.
    #[cfg(feature = "write")]
    crate::pending_collect::probe::note_execution(ctx, machine, &core.target, call, res);

    let (status, reason_code, reason, remediation, tx_hash, detail_override) = match res {
        Ok(ExecOutcome::Executed(r)) => {
            // A dropped tx may still mine; record it as pending so the reconcile pass resolves it against chain state.
            let status = match r.status.as_str() {
                // A successful bridge send is not settled: the destination fill is the binding truth. Keep it
                // `pending`; the "bridge" resolver (bridges::resolve) eventually flips it to
                // `executed`/`refunded`.
                "success" if matches!(call, CallSpec::Bridge { .. }) => st::PENDING,
                // The single mapping from outcome to row status; the tool's returned status derives from the
                // same fact.
                other => crate::broadcast_outcome::operation_status(other),
            };
            let reason = r
                .error
                .as_ref()
                .map(|e| format!("[{}] {}", e.code, e.explanation));
            // A reverted bridge send never moved any input tokens (nothing to track); a dropped one may
            // still land, so the reconcile "bridge" resolver needs a PendingBridge-shaped detail
            // (deposit_id=None) to recover the correlation id from op.tx_hash once the receipt appears.
            let detail_override = match call {
                CallSpec::Bridge { order } if r.status != "reverted" => {
                    pending_bridge_detail(ctx, machine, order, r, now)
                }
                _ => None,
            };
            (
                status,
                r.error.as_ref().map(|e| e.code.clone()),
                reason,
                r.error.as_ref().and_then(|e| e.remediation.clone()),
                r.tx_hash.clone(),
                detail_override,
            )
        }
        // Reviews are a deliberate, already-surfaced rail, not an incomplete op.
        Ok(ExecOutcome::PendingConfirmation { .. }) => return,
        Err(e) => {
            // A fresh Err classifies normally, but a retry under a reused idempotency_key must never
            // overwrite a live in-flight row: if an op row already exists for this id and it carries a
            // broadcast handle (tx_hash) or its detail parses as a PendingBridge, a real send is being
            // tracked. Keep the existing row untouched.
            // Bound in its own statement: the body re-locks the indexer to append an attempt, and a guard
            // alive in an `if let` scrutinee would deadlock it (tests/lock_discipline.rs).
            let existing = ctx
                .indexer
                .lock()
                .unwrap()
                .get_operation(&core.idempotency_key);
            if let Ok(Some(existing)) = existing {
                let has_tx = existing.tx_hash.is_some();
                let is_pending_bridge =
                    serde_json::from_str::<crate::bridges::PendingBridge>(&existing.detail_json)
                        .is_ok();
                // An outcome nobody established is never overwritten by a later classification; only
                // reconcile or a human resolves it. Nor is a person's finding that it did go out: a hash-less
                // `executed_attested` row is what keeps a same-key retry refused (`already_broadcast`).
                let unresolved = matches!(
                    existing.status.as_str(),
                    st::SEND_UNCONFIRMED
                        | st::RECEIPT_UNCONFIRMED
                        | st::MANUAL_CHECK_REQUIRED
                        | st::EXECUTED_ATTESTED
                ) || crate::reliability::is_probed_pending(&existing);
                if has_tx || is_pending_bridge || unresolved {
                    let (s, code, reason, _) = crate::reliability::classify_failure(e);
                    let _ = ctx.indexer.lock().unwrap().record_attempt(
                        &core.idempotency_key,
                        now,
                        s,
                        code.as_deref(),
                        Some(&reason),
                    );
                    tracing::warn!(
                        op = %core.idempotency_key,
                        error = %e,
                        status = %existing.status,
                        has_tx,
                        is_pending_bridge,
                        "attempt failed over an unresolved or in-flight row — recorded as an attempt, row kept"
                    );
                    return;
                }
            }
            let (status, code, reason, remediation) = crate::reliability::classify_failure(e);
            // A failed preflight's evidence lands in the operation row, not only in the error the caller
            // holds; the fork snapshot is gone by the time this row is written.
            let detail = match e {
                Error::SimFailed {
                    details: Some(d), ..
                } => serde_json::to_string(&serde_json::json!({
                    "call": call,
                    "sim_failure": d,
                }))
                .ok(),
                _ => None,
            };
            (status, code, Some(reason), remediation, None, detail)
        }
    };
    // A genuine bridge send (detail_override is only built for a non-reverted broadcast; see
    // `pending_bridge_detail`) records `BridgeSent` alongside the pending op row; the destination
    // poller (`bridges::resolve::poll_pending`) later emits `BridgeSettled`/`BridgeTimedOut`/
    // `BridgeRefunded` for the same op id.
    let bridge_sent =
        matches!(call, CallSpec::Bridge { .. }) && detail_override.is_some() && tx_hash.is_some();
    let detail_json = detail_override
        .unwrap_or_else(|| serde_json::to_string(call).unwrap_or_else(|_| "{}".into()));

    let mut detail: serde_json::Value = serde_json::from_str(&detail_json).unwrap_or_default();
    if let Some(cfg) = ctx.settings.machines.get(machine) {
        let summary = serde_json::to_value(call).unwrap_or_default();
        detail["activity_provenance"] = match ctx.libraries.get(machine) {
            Some(lib) => crate::activity::record_with_library(&summary, &cfg.chain, lib, cfg.safe),
            None => crate::activity::record(&summary, &cfg.chain),
        };
        // The module too, so the ledger names the exact scope an executed action ran on (protection_first::ledger_counts).
        if detail["activity_provenance"].is_object() {
            detail["activity_provenance"]["module"] = serde_json::json!(cfg.module);
        }
    }
    #[cfg(feature = "write")]
    if matches!(call, CallSpec::Swap { .. }) && crate::reliability::is_resolvable(status) {
        let before = ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation(&core.idempotency_key);
        crate::writes::open_like::keep_tokens(&mut detail, before.ok().flatten().as_ref());
    }
    let detail_json = serde_json::to_string(&detail).unwrap_or(detail_json);
    let row = crate::indexer::store::OperationRow {
        id: core.idempotency_key.clone(),
        machine: machine.to_string(),
        kind: kind.to_string(),
        status: status.to_string(),
        reason_code,
        reason: reason.filter(|s| !s.is_empty()),
        remediation,
        tx_hash: tx_hash.clone(),
        detail_json,
        created_unix: now,
        updated_unix: now,
    };
    if let Err(e) = ctx.indexer.lock().unwrap().record_operation(&row) {
        tracing::warn!(op = %core.idempotency_key, error = %e, "could not record operation outcome");
        return;
    }
    let _ = ctx.indexer.lock().unwrap().record_attempt(
        &core.idempotency_key,
        now,
        &row.status,
        row.reason_code.as_deref(),
        row.reason.as_deref(),
    );
    if bridge_sent {
        let _ = ctx
            .indexer
            .lock()
            .unwrap()
            .insert_event(&crate::indexer::EventRow {
                machine: machine.to_string(),
                block: 0,
                tx_hash: format!("bridge:{}:sent", core.idempotency_key),
                log_index: 0,
                kind: "BridgeSent".into(),
                initiator: "agent".into(),
                payload_json: serde_json::json!({ "tx_hash": tx_hash }).to_string(),
                ts_unix: Some(now),
            });
    }
}

/// Build the initial `PendingBridge` ledger entry (state `Sent`) for a successfully-broadcast
/// bridge send, serialized into the op row's detail_json (kind "bridge"). The correlation id
/// (`deposit_id`) and fill deadline come from the decoded `AcrossDeposit` event when the
/// receipt had one; `output_amount` falls back to `min_output_amount`. Returns `None` only if
/// `machine` has no config, so the caller falls back to the plain CallSpec detail.
fn pending_bridge_detail(
    ctx: &PipelineCtx,
    machine: &str,
    order: &crate::writes::BridgeOrderArgs,
    r: &ExecutionResult,
    now: i64,
) -> Option<String> {
    let cfg = ctx.settings.machines.get(machine)?;
    let event = r
        .decoded_events
        .iter()
        .find(|e| e["event"] == "AcrossDeposit");
    let deposit_id = event
        .and_then(|e| e["deposit_id"].as_str())
        .map(str::to_string);
    let fill_deadline_unix = event.and_then(|e| e["fill_deadline"].as_i64());
    let output_amount = event
        .and_then(|e| e["output_amount"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| order.min_output_amount.clone());
    let dest_chain_id = crate::chain::chain_id_for(&order.dest_chain).unwrap_or(0);
    let pending = crate::bridges::PendingBridge {
        bridge: crate::bridges::BridgeKind::from_id(order.bridge_id)
            .map(|k| k.label().to_string())
            .unwrap_or_else(|| order.bridge_id.to_string()),
        bridge_id: order.bridge_id,
        source_chain: cfg.chain.clone(),
        dest_chain: order.dest_chain.clone(),
        dest_chain_id,
        input_token: order.input_token.clone(),
        output_token: order.output_token.clone(),
        input_amount: order.input_amount.clone(),
        min_output_amount: order.min_output_amount.clone(),
        output_amount,
        // The resolved recipient, never the caller's blank: the same function the executed call
        // resolved with, so the row and the transaction cannot disagree.
        recipient: format!(
            "{:?}",
            resolve_bridge_recipient(&ctx.settings, cfg, order).ok()?
        ),
        deposit_id,
        source_tx: r.tx_hash.clone(),
        sent_block: r.block,
        sent_unix: now,
        fill_deadline_unix,
        state: crate::bridges::BridgeState::Sent,
        received_tx: None,
        received_amount: None,
        shortfall: None,
        timeout_notified: false,
        dest_scan_from: None,
        dest_scan_window: None,
        refund_scan_from: None,
        dest_scanned_unix: None,
        tracking: None,
        // CCTP claim state starts empty for every bridge, including Across, which has nothing to claim.
        claim_tx: None,
        claim_submitted_unix: None,
        attestation_status: None,
        escalation_notified: false,
        forward_state: None,
        cctp_route: r
            .notes
            .as_ref()
            .and_then(|n| n.get("cctp_route"))
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
        settled_by: None,
    };
    serde_json::to_string(&pending).ok()
}

/// Whether this attempt wrote its pre-send probe. Only then can its send have left; a hold
/// this attempt created is otherwise released.
pub(crate) fn probe_written(
    before: Option<&crate::indexer::store::OperationRow>,
    after: Option<&crate::indexer::store::OperationRow>,
) -> bool {
    let Some(a) = after else { return false };
    a.detail_json.contains("\"broadcast_probe\"")
        && before.is_none_or(|b| {
            b.status != a.status
                || b.updated_unix != a.updated_unix
                || b.detail_json != a.detail_json
        })
}

/// How an execute attempt ended, for settling its policy hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttemptEnd {
    /// Mined and reverted: nothing moved.
    Reverted,
    /// Mined successfully.
    Sent,
    /// Returned an error.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HoldAction {
    Discard,
    Commit,
    Keep,
}

/// The hold table for one attempt. `after` is the operation row read after the attempt; `Err`
/// means it could not be read, and then a failed attempt keeps its hold (fail closed).
pub(crate) fn hold_disposition(
    hold: crate::indexer::store::Hold,
    end: AttemptEnd,
    before: Option<&crate::indexer::store::OperationRow>,
    after: std::result::Result<Option<&crate::indexer::store::OperationRow>, ()>,
) -> HoldAction {
    match end {
        AttemptEnd::Reverted => HoldAction::Discard,
        AttemptEnd::Sent => HoldAction::Commit,
        AttemptEnd::Failed => {
            let Ok(after) = after else {
                return HoldAction::Keep;
            };
            let proven_unsent =
                after.is_some_and(|op| op.status == crate::reliability::status::NEVER_BROADCAST);
            let never_reached_send =
                hold == crate::indexer::store::Hold::Created && !probe_written(before, after);
            if never_reached_send || proven_unsent {
                HoldAction::Discard
            } else {
                // A pre-send probe this attempt wrote, or a reused hold: keep it until reconcile or a human
                // establishes the outcome.
                HoldAction::Keep
            }
        }
    }
}

/// `Err(SimulationExpired)` when the caller's receipt was already past its window on arrival.
/// Any other answer (fresh, unknown id) is left to the authoritative checks later.
pub(crate) fn expired_on_arrival(state_dir: &std::path::Path, id: &str, now: i64) -> Result<()> {
    match crate::writes::receipt_window::check(state_dir, id, now) {
        Err(e @ Error::SimulationExpired { .. }) => Err(e),
        _ => Ok(()),
    }
}

/// What an expired simulation was for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExpiredCall {
    /// Exactly this call, as it would be built now.
    Same,
    /// A swap whose quote has expired too.
    NewQuote,
    /// Another call, or nothing Orbit can tell.
    Other,
}

/// Whether `receipt` is the simulation of exactly this call. It only reads: the receipt isn't used
/// up, and nothing is reserved or recorded.
pub(crate) async fn expired_call(
    ctx: &PipelineCtx,
    machine: &str,
    call: &CallSpec,
    receipt: &str,
    from: Address,
    run_on: crate::writes::RunOn,
) -> ExpiredCall {
    // Asked before resolving, which would fetch another quote.
    if let CallSpec::Swap {
        quote_id: Some(id), ..
    } = call
        && matches!(
            ctx.quotes.get_fresh(id, machine),
            Err(Error::QuoteStale { .. })
        )
    {
        return ExpiredCall::NewQuote;
    }
    let same = async {
        let ctx = &ctx.for_run(run_on)?;
        let cfg = ctx.cfg(machine)?;
        let lib = ctx.lib(machine)?;
        let resolved =
            crate::heap_future::on_heap(|| resolve_call(ctx, machine, cfg, call)).await?;
        if resolved.requote.is_some() {
            return Ok(ExpiredCall::NewQuote);
        }
        let built = build_governed_call(
            ctx,
            machine,
            cfg,
            lib,
            &resolved.call,
            resolved.claim.as_ref(),
        )?;
        ctx.receipts.peek(
            receipt,
            crate::writes::build::call_key(&cfg.chain, machine, from, &built),
        )?;
        Ok::<_, Error>(ExpiredCall::Same)
    };
    same.await.unwrap_or(ExpiredCall::Other)
}

/// Replace the caller's receipt with the fresh facts simulation only when the caller's receipt
/// is for this exact call and merely outlived its window.
pub(crate) fn substitute_stale_receipt(window: &Result<()>, same_call: bool) -> bool {
    same_call && matches!(window, Err(Error::SimulationExpired { .. }))
}

async fn run_execute(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    built: &BuiltCall,
    core: &ExecuteArgsCore,
    policy: Option<&crate::policy::PolicyResult>,
    operating_mode: &str,
    // What the execute-time preflight mined with. The broadcast spends this, so the proven and the
    // signed transaction carry the same budget (writes::gas::send_limit).
    gas_budget: Option<&crate::writes::gas::GasBudget>,
    // The request this key is first used for, written with the ledger row.
    request_digest: Option<&str>,
    // What the execute-time simulation shows of the order (`core_perp::only_closes`).
    only_closes: bool,
) -> Result<ExecutionResult> {
    let subscription_provenance = ctx
        .provenance
        .read()
        .map_err(|_| Error::Config("Package provenance unavailable".into()))?
        .get(machine)
        .cloned()
        .unwrap_or_default();
    let wallet = ctx
        .wallet
        .as_ref()
        .ok_or_else(|| Error::Config("execution requires a configured signer".into()))?;
    let operator = ctx
        .operator
        .ok_or_else(|| Error::Config("operator address unknown".into()))?;
    // Our own transaction is the event most likely to have changed a setup fact (an onboarding
    // batch, a registration, a mode change), so the satisfied-cache is dropped around every send:
    // before, so this send's own gate is not answered from a stale entry, and after, so the next caller re-reads.
    ctx.setup_cache.invalidate_all();
    // The operation row as it stood before this attempt: only a pre-send probe this attempt wrote
    // can mean its send left.
    let before = ctx
        .indexer
        .lock()
        .unwrap()
        .get_operation(&core.idempotency_key)?;
    let hold = if let Some(policy) = policy {
        let store = ctx.indexer.lock().unwrap();
        if store.get_execution(&core.idempotency_key)?.is_some() {
            None // an idempotent readback must never create another charge
        } else {
            if policy.classification == "increase" && policy.spend_notional_raw.is_none() {
                return Err(Error::Config(
                    "Cannot reserve the authorized deployment amount. Nothing was sent.".into(),
                ));
            }
            let spend = crate::indexer::SpendRow {
                machine: machine.into(),
                ref_id: core.idempotency_key.clone(),
                ts_unix: chrono::Utc::now().timestamp(),
                kind: policy.classification.into(),
                notional_raw: policy.spend_notional_raw.unwrap_or(U256::ZERO).to_string(),
                recipient: policy.spend_recipient.map(|a| a.to_checksum(None)),
            };
            Some((store.reserve_or_reuse_policy(&spend)?, spend))
        }
    } else {
        None
    };
    let outcome = execute(
        machine,
        cfg,
        lib,
        built,
        core,
        wallet,
        operator,
        &ctx.forks,
        &ctx.receipts,
        &ctx.indexer,
        &ctx.audit,
        &ctx.settings,
        policy.map(policy_ledger_json),
        policy.is_some_and(|p| p.declared_exit_evidenced),
        policy.map(|p| p.classification),
        &ctx.mandates,
        operating_mode,
        &ctx.send_lock,
        &ctx.send_gate,
        &ctx.orbit_hook,
        gas_budget,
        &subscription_provenance,
        request_digest,
        only_closes,
    )
    .await;
    if let Some((hold, spend)) = hold {
        let store = ctx.indexer.lock().unwrap();
        let key = &core.idempotency_key;
        let after = store.get_operation(key).map_err(|error| {
            tracing::warn!(machine, ref_id = %key, %error, "ledger unreadable after the attempt; the hold is kept");
        });
        let end = match &outcome {
            Ok(result) if result.status == "reverted" => AttemptEnd::Reverted,
            Ok(_) => AttemptEnd::Sent,
            Err(_) => AttemptEnd::Failed,
        };
        let bookkeeping = match hold_disposition(
            hold,
            end,
            before.as_ref(),
            after.as_ref().map(Option::as_ref).map_err(|_| ()),
        ) {
            HoldAction::Discard => {
                // A mined revert is over: there is nothing left to note.
                let wrote = end == AttemptEnd::Failed
                    && after
                        .as_ref()
                        .is_ok_and(|after| probe_written(before.as_ref(), after.as_ref()));
                crate::reliability::first_send::give_back(&store, machine, key, wrote)
            }
            // Charged even if reconcile released a shared hold meanwhile.
            HoldAction::Commit => store.commit_attempt_spend(&spend),
            HoldAction::Keep => Ok(()),
        };
        if let Err(error) = bookkeeping {
            // The durable reservation remains counted even if settlement of
            // bookkeeping fails after a successful transaction.
            tracing::warn!(machine, ref_id=%core.idempotency_key, %error, "policy reservation retained pending reconciliation");
        }
    }
    let mut result = outcome?;
    if !result.duplicate
        && let Ok(summary) = serde_json::from_str::<serde_json::Value>(&built.summary_json)
        && let Some(route) = summary.get("cctp_route").filter(|v| !v.is_null())
    {
        let mut notes = result.notes.take().unwrap_or_else(|| serde_json::json!({}));
        notes["cctp_route"] = route.clone();
        result.notes = Some(notes);
    }
    Ok(result)
}

async fn lock_policy_budget(ctx: &PipelineCtx) -> Result<crate::writes::send_gate::SendGuard> {
    let guard =
        crate::writes::send_gate::SendGate::at(ctx.settings.state_dir().join("policy.lock"))
            .lock()
            .await?;
    ctx.indexer
        .lock()
        .unwrap()
        .clear_unstarted_policy_reservations()?;
    Ok(guard)
}

#[cfg(feature = "write")]
fn pending_review_id(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    built: &BuiltCall,
    core: &ExecuteArgsCore,
    ordinary_id: String,
) -> Result<String> {
    if crate::tools::subscription_checkout_tools::restricted(&core.idempotency_key) {
        if !matches!(core.target, ExecTarget::Mainnet) {
            // A reserved review key sent to a practice run.
            return Err(Error::InputRefused {
                code: "reviewed_target_required",
                message: "Subscription approval requires its reviewed mainnet target".into(),
            });
        }
        let lib = ctx
            .libraries
            .get(machine)
            .ok_or_else(|| Error::Config("Subscription library unavailable".into()))?;
        crate::tools::subscription_checkout_tools::validate_dispatch(
            &ctx.settings,
            machine,
            cfg,
            ctx.operator
                .ok_or_else(|| Error::Config("Subscription operator unavailable".into()))?,
            lib,
            built,
            &core.idempotency_key,
        )
        .map_err(Error::Config)?;
        return Ok(core.idempotency_key.clone());
    }
    if !crate::writes::protection_budget::restricted(&core.idempotency_key) {
        return Ok(ordinary_id);
    }
    if !matches!(core.target, ExecTarget::Mainnet) {
        return Err(Error::InputRefused {
            code: "reviewed_target_required",
            message: "Protection review requires the reviewed mainnet target".into(),
        });
    }
    crate::writes::protection_budget::validate_for_queue(
        &ctx.settings.state_dir(),
        &core.idempotency_key,
        machine,
        cfg,
        ctx.operator
            .ok_or_else(|| Error::Config("Protection operator unavailable".into()))?,
        built,
    )
    .map_err(Error::Config)?;
    Ok(core.idempotency_key.clone())
}

/// An earlier attempt under this key was refused, and the action is queued now: the old entry no
/// longer says what became of it. One that may have been sent stays as it is.
#[cfg(feature = "write")]
fn close_refused_attempt(store: &IndexerStore, key: &str, now: i64) {
    if let Err(e) = crate::reliability::settle::settle_requeued(store, key, now) {
        tracing::warn!(op = %key, error = %e, "the refused attempt of a queued action stays open");
    }
}

/// Protected operation IDs are also review IDs. Preserve the first scheduled review atomically,
/// including terminal/claimed rows; a repeated proposal never creates another timer or extends
/// the original approval window.
#[cfg(feature = "write")]
fn preserve_pending_review(
    store: &Arc<Mutex<IndexerStore>>,
    pending: PendingConfirmation,
    protected: bool,
) -> Result<(PendingConfirmation, bool)> {
    let guard = store.lock().unwrap();
    if protected && let Some(existing) = guard.get_pending(&pending.id)? {
        if existing.machine != pending.machine
            || existing.call_spec_json != pending.call_spec_json
            || existing.target != pending.target
        {
            return Err(Error::Config(
                "Protected review identity conflicts with its saved action".into(),
            ));
        }
        return Ok((existing, false));
    }
    guard.insert_pending(&pending)?;
    Ok((pending, true))
}

#[cfg(feature = "write")]
fn confirmed_core(pending_id: &str, sim_receipt: String, target: ExecTarget) -> ExecuteArgsCore {
    ExecuteArgsCore {
        sim_receipt,
        idempotency_key: pending_id.to_string(),
        initiator: "human_confirmed".into(),
        target,
    }
}

/// A review-path exit that never reached a send still belongs in the operations ledger, where
/// `list_incomplete_operations` shows an approved action did not happen.
///
/// Terminal by construction, never `pending`: nothing was broadcast, so no reconcile pass could
/// ever resolve it.
#[cfg(feature = "write")]
/// The acting Safe's saved reading, read again when it is old by the test the agent's tools use
/// (`tools::snapshot_needs_refresh`: older than three poll intervals or NAV not positive, or a
/// transfer landed since; none saved counts as old). One read (`owner::first_reading`), waited
/// on as long as the tool path waits; a read still running then goes on in the background.
async fn refresh_acting_reading(ctx: &PipelineCtx, machine: &str, chain: &str) -> ReadingRefresh {
    if !acting_reading_is_old(ctx, machine, chain, chrono::Utc::now().timestamp()) {
        return ReadingRefresh::NotDue;
    }
    let started = std::time::Instant::now();
    // The tool path's bound (`ensure_nav_fresh`), so both paths wait the same before a recheck.
    let rows = crate::owner::first_reading::wait(
        crate::owner::first_reading::start(ctx, &[machine.to_owned()]),
        std::time::Duration::from_secs(crate::portfolio::poller::MACHINE_POLL_TIMEOUT_S),
    )
    .await;
    let outcome = reading_refresh_of(&rows);
    tracing::info!(
        machine,
        ms = started.elapsed().as_millis() as u64,
        outcome = outcome.word(),
        "reviewed send: read the wallet again before the recheck"
    );
    outcome
}

/// What [`refresh_acting_reading`] did: the reading wasn't old, or it was read again, or the read
/// failed or took too long (the saved reading stays).
#[cfg(feature = "write")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadingRefresh {
    NotDue,
    Read,
    Failed,
}

#[cfg(feature = "write")]
impl ReadingRefresh {
    pub(crate) fn word(self) -> &'static str {
        match self {
            ReadingRefresh::NotDue => "not_due",
            ReadingRefresh::Read => "read",
            ReadingRefresh::Failed => "failed",
        }
    }
}

/// A refresh read failed when its row says `not_recorded` (or there is no row).
#[cfg(feature = "write")]
pub(crate) fn reading_refresh_of(rows: &serde_json::Value) -> ReadingRefresh {
    match rows.get(0) {
        Some(r) if r["snapshot"] != "not_recorded" => ReadingRefresh::Read,
        _ => ReadingRefresh::Failed,
    }
}

/// How many times an approved review is kept for another approval when its recheck refused only
/// because a wallet's reading was old or unreadable. The next refusal of that kind ends it.
#[cfg(feature = "write")]
pub(crate) const REVIEW_KEPT_FOR_READING_MAX: u32 = 2;

/// Whether a recheck refusal is about a wallet's reading (old or unreadable), not the action: a
/// later approval can pass once the reading is fresh.
#[cfg(feature = "write")]
pub(crate) fn reading_rule(rule: &str) -> bool {
    rule.ends_with(".nav_stale_safe")
        || rule == format!("{}.unverifiable", crate::policy::global_eval::BORROW_RULE)
        || rule.ends_with(&format!(".{}", crate::policy::global_eval::NAV_UNREAD_SAFE))
}

/// The times this review was already kept for a reading (from its row's `result_json`). No row
/// text, or one without the field, was never kept. A row that can't be read counts as kept the
/// most times, so an unreadable count never buys another keep.
pub(crate) fn kept_for_reading(result_json: Option<&str>) -> u32 {
    let Some(text) = result_json else {
        return 0;
    };
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(v) => match &v["kept_for_reading"] {
            serde_json::Value::Null => 0,
            n => n
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(REVIEW_KEPT_FOR_READING_MAX),
        },
        Err(_) => REVIEW_KEPT_FOR_READING_MAX,
    }
}

/// Whether a recheck refusal keeps the review for another approval, and the count it then carries:
/// only a refusal about a wallet's reading, and only [`REVIEW_KEPT_FOR_READING_MAX`] times.
#[cfg(feature = "write")]
pub(crate) fn keep_for_reading(rule: &str, result_json: Option<&str>) -> Option<u32> {
    let kept = kept_for_reading(result_json);
    (reading_rule(rule) && kept < REVIEW_KEPT_FOR_READING_MAX).then_some(kept + 1)
}

/// The review status after an execution error: an unknown send outcome is `unresolved` (it may
/// still land; the review must never read as failed), anything else `failed`.
#[cfg(feature = "write")]
pub(crate) fn review_status_after_error(e: &Error) -> (&'static str, &'static str) {
    match e {
        // Signed and refused for want of gas: it may still arrive, and an action prepared again
        // would go out beside it under another key.
        Error::BroadcastUnknown(_) | Error::SendRefusedForGas { .. } => {
            ("unresolved", "ReviewUnresolved")
        }
        _ => ("failed", "ReviewFailed"),
    }
}

/// Whether [`refresh_acting_reading`] reads the Safe again.
pub(crate) fn acting_reading_is_old(
    ctx: &PipelineCtx,
    machine: &str,
    chain: &str,
    now: i64,
) -> bool {
    let latest = { ctx.indexer.lock().unwrap().latest_snapshot(machine) };
    match latest {
        Ok(Some(row)) => {
            crate::tools::snapshot_needs_refresh(
                row.ts_unix,
                now,
                ctx.settings.mcp.poll_interval_s,
                &row.nav,
            ) || crate::portfolio::reading_misses_a_transfer(&ctx.indexer, &row, chain)
        }
        _ => true,
    }
}

fn record_review_exit(
    ctx: &PipelineCtx,
    machine: &str,
    pending_id: &str,
    call: &CallSpec,
    err: &crate::error::Error,
) {
    let core = ExecuteArgsCore {
        sim_receipt: String::new(),
        idempotency_key: pending_id.to_string(),
        initiator: "human_confirmed".into(),
        target: ExecTarget::Mainnet,
    };
    record_operation_outcome(ctx, machine, &core, call, Err(err));
}

/// Compact policy block persisted on the execution ledger row: the verdict and the rules that
/// were evaluated to authorize this execution, plus the governance stamp (which mandate document
/// and who signed it), since the ledger outlives the mandate.
fn policy_ledger_json(p: &crate::policy::PolicyResult) -> String {
    let mut out = serde_json::Map::new();
    p.governance.embed(&mut out);
    out.insert(
        "verdict".into(),
        serde_json::to_value(&p.verdict).unwrap_or_default(),
    );
    out.insert(
        "rules_evaluated".into(),
        serde_json::to_value(&p.rules_evaluated).unwrap_or_default(),
    );
    out.insert("policy_is_primary".into(), p.policy_is_primary.into());
    out.insert("classification".into(), p.classification.into());
    if let Some(note) = &p.facts_unconfirmed {
        out.insert("facts_unconfirmed".into(), note.clone().into());
    }
    serde_json::Value::Object(out).to_string()
}

/// Post-success bookkeeping: increases/swaps consume the daily budget.
#[allow(clippy::too_many_arguments)]
async fn record_spend_if_deployment(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    call: &CallSpec,
    built: &BuiltCall,
    facts_sim: &SimulationResult,
    core_charge: Option<U256>,
    ref_id: &str,
    dev: bool,
) {
    let (kind, notional) = if let Some(n) = core_charge {
        // Use the exact cap-evaluated amount even if Core reads fail after send.
        ("increase", Some(n))
    } else {
        let gathered = match gather_facts(ctx, machine, cfg, call, built, facts_sim, dev).await {
            Ok(g) => g,
            Err(_) => return,
        };
        let kind = match call {
            CallSpec::Swap { .. } => "swap",
            _ => {
                // Classify with a minimal facts view.
                let facts = ActionFacts {
                    call,
                    built,
                    sim: facts_sim,
                    notional_raw: gathered.notional_raw,
                    is_debt_position: gathered.is_debt_position,
                    position_id: gathered.position_id.clone(),
                    nav_raw: gathered.nav_raw,
                    nav_unavailable_reason: gathered.nav_unavailable_reason,
                    core_order_direction: gathered.core_order_direction,
                    position_value_after_raw: gathered.position_value_after_raw,
                    ccy_decimals: gathered.ccy_decimals,
                    swap_into_accounting: gathered.swap_into_accounting,
                    matrix: None,
                    feed: None, // classification only; no policy decision here
                    manifest_direction: manifest_direction(
                        ctx,
                        machine,
                        gathered.position_id.as_deref(),
                        call,
                    ),
                    harvest_refusal: harvest_refusal(ctx, machine, call),
                    // Classification only; the row below takes the recipient itself.
                    leaf_recipient: None,
                    fixed_recipient: None,
                    unread_recipient: None,
                    // `classify` never reads `starts_exit` (only the engine's severity/L2 gates do), so skip the
                    // registry/provenance read.
                    starts_exit: false,
                    collect_record_open: None, // classification only; no cadence decision here
                    core_open_position: gathered.core_open_position,
                    core_close_unread: gathered.core_close_unread,
                    feed_age_s: None, // classification only; no staleness decision here
                };
                match crate::policy::engine::classify(&facts) {
                    "increase" => "increase",
                    _ => return, // exits/neutral don't consume deployment budget
                }
            }
        };
        (kind, gathered.notional_raw)
    };
    // A transfer the permission fixes the recipient of charges that recipient's window too.
    let recipient = fixed_recipient(ctx, machine, call)
        .or_else(|| owner_leaf_for(ctx, machine, call).map(|l| l.recipient))
        .map(|r| r.to_checksum(None));
    if let Some(n) = notional {
        // This row is the daily-deployment counter: a swallowed failure means the next action's 24h cap
        // compares against a sum missing this deployment (fail-open). Never fail the execution over
        // bookkeeping, but say loudly that the cap under-counts until the ledger recovers.
        if let Err(e) = ctx
            .indexer
            .lock()
            .unwrap()
            .record_spend(&crate::indexer::SpendRow {
                machine: machine.to_string(),
                ts_unix: chrono::Utc::now().timestamp(),
                kind: kind.into(),
                notional_raw: n.to_string(),
                ref_id: ref_id.to_string(),
                recipient,
            })
        {
            tracing::warn!(
                machine,
                ref_id,
                notional = %n,
                error = %e,
                "spend row NOT recorded — the rolling-24h deployment cap under-counts this deployment until the ledger recovers"
            );
        }
    }
}

/// Owner-approval path: re-simulate fresh, re-evaluate policy with confirm thresholds bypassed
/// (hard denies still deny: approval never overrides caps), then execute as human_confirmed.
/// How a pending review was resolved, stored verbatim in the audit ledger.
/// `source` is "owner_page" | "owner_signature" | "veto_window_elapsed" (DIA-3422: the agent's
/// relayed yes is never a source).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ReviewResolution {
    pub source: String,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_message_quote: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    /// For `owner_signature` only, the digest of the exact stored call the owner signed for.
    /// `require_authority` compares it with the review's call next to the claim. Set only in code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_call_digest: Option<String>,
}

impl ReviewResolution {
    pub fn owner_page(outcome: &str) -> Self {
        Self {
            source: "owner_page".into(),
            outcome: outcome.into(),
            user_message_quote: None,
            channel: Some("owner_page".into()),
            timestamp: None,
            signed_call_digest: None,
        }
    }
    pub fn veto_elapsed() -> Self {
        Self {
            source: "veto_window_elapsed".into(),
            outcome: "auto_executed".into(),
            user_message_quote: None,
            channel: None,
            timestamp: None,
            signed_call_digest: None,
        }
    }
}

/// Woken when a review sends its action, so the stop-loss pass looks at once (a stop given with a
/// perp order waits on the review's send).
static REVIEWED_SEND: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// A review sent its action: wake whatever waits on [`reviewed_send_waited`]. A wake with nobody
/// waiting is kept for the next wait.
pub fn reviewed_send_done() {
    REVIEWED_SEND.notify_one();
}

/// Live actions a review executed since they were last taken: the wallet and the moment the action
/// was known to have executed. The stop watch takes them and clears Orbit's leftover stop-loss and
/// take-profit orders, as a direct send does itself.
static REVIEWED_EXECUTED: std::sync::Mutex<Vec<(String, u64)>> = std::sync::Mutex::new(Vec::new());

fn note_reviewed_execution(ctx: &PipelineCtx, pending_id: &str, result: &ExecutionResult) {
    if result.duplicate
        || !matches!(
            result.status.as_str(),
            "success" | core_transfer::SENT_WAITING_FOR_HYPERLIQUID
        )
    {
        return;
    }
    let row = ctx.indexer.lock().unwrap().get_pending(pending_id);
    if let Ok(Some(p)) = row {
        note_recovered_execution(&p);
    }
}

/// An executed review joins the stop clean-up when it was live. Called directly for one whose run
/// was cut short after its send, once the ledger showed it executed.
pub(crate) fn note_recovered_execution(p: &PendingConfirmation) {
    if p.target == "mainnet" {
        REVIEWED_EXECUTED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((p.machine.clone(), crate::reads::hypercore::now()));
    }
}

/// A review whose earlier run was cut short after its send takes that send's status and answers
/// with its stored result: nothing is sent again, and it never waits or reads as rejected. `None`:
/// it was never sent. A ledger that can't be read is an error, and the review stays claimed (the
/// stranded sweep looks again). `exec_ctx` holds the ledger this review runs on (practice or live).
fn already_sent_review(
    ctx: &PipelineCtx,
    exec_ctx: &PipelineCtx,
    pending: &PendingConfirmation,
) -> Result<Option<ExecutionResult>> {
    // Bound in its own statement: the review's own store is locked below, and may be the same one.
    let sent = exec_ctx.indexer.lock().unwrap().sent_review(&pending.id);
    let sent = match sent {
        Ok(None) => return Ok(None),
        Ok(Some(sent)) => sent,
        Err(e) => {
            return Err(Error::BroadcastUnknown(format!(
                "review `{}` may have gone through already: Orbit's own record of what it sent \
                 can't be read ({e}). Check first; this approval didn't send it again",
                pending.id
            )));
        }
    };
    let now = chrono::Utc::now().timestamp();
    ctx.indexer
        .lock()
        .unwrap()
        .settle_sent_review(pending, &sent, now)?;
    if sent.status == "executed" {
        note_recovered_execution(pending);
        reviewed_send_done();
    }
    match serde_json::from_str::<ExecutionResult>(&sent.result_json) {
        Ok(mut result) => {
            result.duplicate = true;
            Ok(Some(result))
        }
        // Only the operations row knows of it.
        Err(_) => Err(Error::BroadcastUnknown(format!(
            "review `{}` was already approved, and its action was sent or may have been (now \
             `{}`{}). Check it first; this approval didn't send it again",
            pending.id,
            sent.status,
            sent.tx_hash
                .as_deref()
                .map(|h| format!(", tx {h}"))
                .unwrap_or_default()
        ))),
    }
}

/// The actions reviews executed since the last call, each given once.
pub fn take_reviewed_executions() -> Vec<(String, u64)> {
    std::mem::take(&mut *REVIEWED_EXECUTED.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Resolves when a review sent its action (or at once when one did since the last wait).
pub async fn reviewed_send_waited() {
    REVIEWED_SEND.notified().await;
}

/// A review that runs by itself and stopped before its send is due again this much later.
const REVIEW_RETRY_S: i64 = 300;

/// [`run_confirmed_inner`], then a wake for the stop-loss pass when the review sent its action. A
/// run that stopped before its send gives the review back, so it never reads as being sent.
pub async fn run_confirmed(
    ctx: &PipelineCtx,
    pending_id: &str,
    resolution: &ReviewResolution,
) -> Result<ExecutionResult> {
    let mut unsent_claim = None;
    let result = run_confirmed_inner(ctx, pending_id, resolution, &mut unsent_claim).await;
    match &result {
        Ok(r) => {
            note_reviewed_execution(ctx, pending_id, r);
            reviewed_send_done();
        }
        Err(e) => {
            if let Some(claimed) = unsent_claim {
                give_back_unsent(ctx, pending_id, claimed, e);
            }
        }
    }
    result
}

/// The review claimed at `claimed` goes back to waiting: its run failed before anything was sent.
/// A run that already gave it another status keeps that one.
fn give_back_unsent(ctx: &PipelineCtx, pending_id: &str, claimed: i64, e: &Error) {
    let now = chrono::Utc::now().timestamp();
    let guard = ctx.indexer.lock().unwrap();
    match guard.release_claim(pending_id, claimed, now + REVIEW_RETRY_S) {
        Ok(true) => {
            if let Ok(Some(p)) = guard.get_pending(pending_id) {
                let _ = guard.record_review_event(
                    &p.machine,
                    pending_id,
                    "ReviewKept",
                    "pending",
                    "system",
                    serde_json::json!({ "phase": "before the send", "reason": e.to_string() }),
                    now,
                );
            }
        }
        Ok(false) => {}
        Err(err) => {
            tracing::warn!(pending_id = %pending_id, error = %err, "review not given back; the stranded sweep recovers it")
        }
    }
}

async fn run_confirmed_inner(
    ctx: &PipelineCtx,
    pending_id: &str,
    resolution: &ReviewResolution,
    unsent_claim: &mut Option<i64>,
) -> Result<ExecutionResult> {
    // Only the owner page, the signed veto window, or a verified owner signature may execute a
    // review (DIA-3422: never the agent's word; fully checked before claim).
    agent_approval::require_known_source(resolution)?;
    // Acquire before claiming the review: a busy gate must leave it reviewable and expiry/claim
    // checks must use state read after the wait.
    let _policy_gate = lock_policy_budget(ctx).await?;
    // (approval-time re-quote note is attached to the result below)
    let now = chrono::Utc::now().timestamp();
    let pending = ctx
        .indexer
        .lock()
        .unwrap()
        .get_pending(pending_id)?
        .ok_or_else(|| Error::InvalidParams(format!("unknown pending id `{}`", pending_id)))?;
    if pending.status != "pending" {
        return Err(Error::InvalidParams(format!(
            "pending confirmation `{}` is {}, not approvable",
            pending_id, pending.status
        )));
    }
    if pending.expires_unix < now {
        let guard = ctx.indexer.lock().unwrap();
        if !guard.expire_pending(pending_id)? {
            return Err(Error::InvalidParams(format!(
                "pending confirmation `{pending_id}` changed meanwhile; nothing was sent by this \
                 call. Read it again."
            )));
        }
        let _ = guard.record_review_event(
            &pending.machine,
            pending_id,
            "ReviewExpired",
            "expired",
            "system",
            serde_json::json!({
                "reason": "review window expired before the outcome could apply",
                "expires_unix": pending.expires_unix,
                "mode": pending.mode,
            }),
            now,
        );
        drop(guard);
        let err = Error::ReviewExpired(pending_id.to_string());
        // The call spec is stored on the pending row; if it will not parse we still record the exit,
        // just without the call detail.
        if let Ok(spec) = serde_json::from_str::<CallSpec>(&pending.call_spec_json) {
            record_review_exit(ctx, &pending.machine, pending_id, &spec, &err);
        }
        return Err(err);
    }
    // A review recorded by a practice run has nothing to approve outside developer mode.
    let run_on = if pending.target == "mainnet" {
        crate::writes::RunOn::Live
    } else {
        crate::writes::RunOn::Fork
    };
    crate::writes::run_on::authorize(run_on, ctx.settings.mcp.dev_mode)?;
    let exec_ctx = ctx.for_run(run_on)?;

    if crate::writes::protection_budget::restricted(pending_id) {
        if pending.target != "mainnet" {
            return Err(Error::Config(
                "Protection review target differs from its original budget".into(),
            ));
        }
        crate::writes::protection_budget::validate_for_approval(
            &ctx.settings.state_dir(),
            pending_id,
            &pending.machine,
            ctx.cfg(&pending.machine)?,
            ctx.operator
                .ok_or_else(|| Error::Config("Protection operator unavailable".into()))?,
        )
        .map_err(Error::Config)?;
    }

    // Atomically claim the row before any of the seconds-long re-quote / re-simulate / policy work
    // below. The status read above is only a cheap early-out for an already-terminal row, not the
    // guard: three unsynchronized callers (owner page, tool, veto poller) can all pass it.
    // `claim_pending` moves the row out of `pending` in one statement, so exactly one caller
    // proceeds. A lost claim is reported as an in-progress conflict, not a failure of this action.
    agent_approval::require_authority(Some(&pending), resolution)?;
    let claimed = chrono::Utc::now().timestamp();
    if !ctx
        .indexer
        .lock()
        .unwrap()
        .claim_pending(pending_id, claimed)?
    {
        return Err(Error::InvalidParams(format!(
            "pending confirmation `{pending_id}` is already being executed by another approval \
             path — nothing was sent by this call"
        )));
    }
    // Before anything that can refuse or give the review back: an earlier run may have sent it.
    if let Some(result) = already_sent_review(ctx, &exec_ctx, &pending)? {
        return Ok(result);
    }
    *unsent_claim = Some(claimed);

    let machine = pending.machine.clone();
    // Lifecycle event for the resolution itself. The record_review_outcome tool writes its own
    // attested ReviewOutcomeRecorded row before calling here; don't double-record that source.
    if resolution.source != "record_review_outcome" {
        let _ = ctx.indexer.lock().unwrap().record_review_event(
            &machine,
            pending_id,
            "ReviewOutcomeRecorded",
            "outcome",
            agent_approval::initiator(resolution),
            serde_json::to_value(resolution).unwrap_or_default(),
            now,
        );
    }
    let cfg = ctx.cfg(&machine)?;
    let lib = ctx.lib(&machine)?;
    let call: CallSpec = serde_json::from_str(&pending.call_spec_json).map_err(|e| {
        Error::Internal(eyre::eyre!(
            "{}",
            crate::redact::scrub(&format!("stored call spec corrupt: {}", e))
        ))
    })?;

    // Approval-time re-quote: the stored order's calldata is stale by the time a human approves.
    // Swaps are re-quoted now, with the approved order's min_out as the floor (adjustable via
    // mcp.approval_requote_drop_bps, default 0), and the on-chain minOutputAmount backstop
    // enforces it. The delta vs the approved quote is recorded in the result.
    let mut approval_requote: Option<serde_json::Value> = None;
    // A rewards claim re-reads this Safe's rewards at approval time.
    let mut approved_claim = None;
    let call: CallSpec = if let CallSpec::Swap {
        order: Some(approved),
        ..
    } = &call
    {
        let approved_min: alloy::primitives::U256 =
            approved.min_output_amount.parse().map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("stored min_output_amount corrupt: {}", e))
                ))
            })?;
        let req = crate::quotes::QuoteRequest {
            chain: &cfg.chain,
            input_token: approved
                .input_token
                .parse()
                .map_err(|e| Error::InvalidParams(format!("stored input_token: {e}")))?,
            output_token: approved
                .output_token
                .parse()
                .map_err(|e| Error::InvalidParams(format!("stored output_token: {e}")))?,
            input_amount: approved
                .input_amount
                .parse()
                .map_err(|e| Error::InvalidParams(format!("stored input_amount: {e}")))?,
            slippage_bps: 50,
            module: cfg.module,
        };
        let (fresh, _) = crate::quotes::best_quote(&ctx.adapters, &req).await?;
        check_requote_answers(&req, &fresh)?;
        let fresh_id = ctx.quotes.put(&machine, fresh.clone());
        let resolved = resolve_call(
            ctx,
            &machine,
            cfg,
            &CallSpec::Swap {
                quote_id: Some(fresh_id),
                order: None,
            },
        )
        .await?;
        let CallSpec::Swap {
            order: Some(mut fresh_order),
            ..
        } = resolved.call
        else {
            return Err(Error::Internal(eyre::eyre!(
                "re-quoted swap did not materialize an order"
            )));
        };
        let drop_bps = ctx.settings.mcp.approval_requote_drop_bps as u64;
        let floor = approved_min * alloy::primitives::U256::from(10_000u64 - drop_bps)
            / alloy::primitives::U256::from(10_000u64);
        let fresh_min: alloy::primitives::U256 = fresh_order
            .min_output_amount
            .parse()
            .unwrap_or(alloy::primitives::U256::ZERO);
        let effective_min = fresh_min.max(floor);
        fresh_order.min_output_amount = effective_min.to_string();
        approval_requote = Some(serde_json::json!({
            "approval_requote": true,
            "approved_min_out": approved_min.to_string(),
            "fresh_min_out": fresh_min.to_string(),
            "effective_min_out": effective_min.to_string(),
            "floor_drop_bps": drop_bps,
            "adapter": fresh.adapter,
        }));
        CallSpec::Swap {
            quote_id: None,
            order: Some(fresh_order),
        }
    } else {
        let resolved = match resolve_call(ctx, &machine, cfg, &call).await {
            Ok(resolved) => resolved,
            Err(err) => {
                // This refusal never changes, so the review ends with its reason instead of
                // waiting to be tried again.
                if matches!(
                    err,
                    Error::InputRefused {
                        code: BRIDGE_ACROSS_OFF | HARVEST_SWAP_ORDERS | RAW_SWAP_ORDER,
                        ..
                    }
                ) {
                    let guard = ctx.indexer.lock().unwrap();
                    guard.set_pending_status(pending_id, "failed", Some(&err.to_string()))?;
                    let _ = guard.record_review_event(
                        &machine,
                        pending_id,
                        "ReviewFailed",
                        "failed",
                        "system",
                        serde_json::json!({ "phase": "before the send", "reason": err.to_string() }),
                        now,
                    );
                    drop(guard);
                    record_review_exit(ctx, &machine, pending_id, &call, &err);
                }
                return Err(err);
            }
        };
        approved_claim = resolved.claim;
        resolved.call
    };

    let built = build_governed_call(ctx, &machine, cfg, lib, &call, approved_claim.as_ref())?;
    // The re-simulation must rehearse the same target the approved action will execute against.
    // Computed here (it is used again for ExecuteArgsCore below).
    let target = if pending.target == "mainnet" {
        ExecTarget::Mainnet
    } else {
        ExecTarget::Dev
    };
    let from = ctx
        .operator
        .ok_or_else(|| Error::Config("operator address unknown".into()))?;

    // An approval or a waiting period usually comes minutes or hours after the agent's last read:
    // the acting Safe's reading is read again here when it is old, as the agent's own tools do
    // before an evaluation (`ensure_nav_fresh`, then simulate), so a fleet-wide limit isn't refused on an old
    // reading. Bounded; a read that fails leaves the saved one, and the limit then refuses as before.
    let _refresh = refresh_acting_reading(ctx, &machine, &cfg.chain).await;
    // Fresh sim + fresh receipt (the queued one may be long stale). Same flow-evidence backend
    // order as execute_with_policy.
    let mut sim = simulate(
        &machine,
        cfg,
        &built,
        from,
        facts_backend(ctx, &cfg.chain),
        &ctx.providers,
        &ctx.forks,
        &ctx.receipts,
        &ctx.settings,
        ctx.tenderly.as_ref(),
        target,
    )
    .await?;
    if !sim.success {
        // The pending row records the explained error; it carries no refusal.
        let _ = explain_failed_step(ctx, &machine, &call, sim.error.as_mut());
        let err = sim_failed_error(sim.error.as_ref());
        let guard = ctx.indexer.lock().unwrap();
        guard.set_pending_status(pending_id, "failed", Some(&err.to_string()))?;
        let _ = guard.record_review_event(
            &machine,
            pending_id,
            "ReviewFailed",
            "failed",
            "system",
            serde_json::json!({ "phase": "re-simulation", "reason": err.to_string() }),
            now,
        );
        drop(guard);
        record_review_exit(ctx, &machine, pending_id, &call, &err);
        return Err(err);
    }

    let mut policy = policy_for(
        ctx,
        &machine,
        cfg,
        &call,
        &built,
        &sim,
        matches!(target, ExecTarget::Dev),
    )
    .await?;
    if late_sends_changed_limits(ctx, Some(&policy), target, pending_id).await {
        policy = policy_for(ctx, &machine, cfg, &call, &built, &sim, false).await?;
    }
    if let Verdict::Deny {
        rule,
        explanation,
        remediation,
    } = &policy.verdict
    {
        let guard = ctx.indexer.lock().unwrap();
        // A refusal only about a wallet's reading keeps the review for another approval, a
        // bounded number of times; nothing was sent. Any other refusal ends it.
        if let Some(kept) = keep_for_reading(rule, pending.result_json.as_deref()) {
            let note = serde_json::json!({
                "kept_for_reading": kept,
                "rule": rule,
                "reason": explanation,
            });
            guard.set_pending_status(pending_id, "pending", Some(&note.to_string()))?;
            let _ = guard.record_review_event(
                &machine,
                pending_id,
                "ReviewKept",
                "pending",
                "system",
                serde_json::json!({ "phase": "policy-recheck", "rule": rule, "reason": explanation, "kept_for_reading": kept }),
                now,
            );
        } else {
            guard.set_pending_status(pending_id, "failed", Some(explanation))?;
            let _ = guard.record_review_event(
                &machine,
                pending_id,
                "ReviewFailed",
                "failed",
                "system",
                serde_json::json!({ "phase": "policy-recheck", "rule": rule, "reason": explanation }),
                now,
            );
        }
        drop(guard);
        let err = Error::PolicyDenied {
            rule: rule.clone(),
            explanation: explanation.clone(),
            remediation: remediation.clone(),
        };
        record_review_exit(ctx, &machine, pending_id, &call, &err);
        return Err(err);
    }
    // NeedsConfirmation is treated as Allow: the human just confirmed it.

    // The Hyperliquid checks a direct send gets, against the balances as they are now. A refusal
    // sends nothing, and the review goes back to waiting.
    let transfer_plan =
        crate::heap_future::on_heap(|| core_transfer::gather(ctx, &machine, cfg, &call, &sim))
            .await?;

    ctx.audit.record(
        "review_resolution",
        &machine,
        // Audit rows label the actual target, never a hardcoded "dev".
        if pending.target == "mainnet" {
            "mainnet"
        } else {
            "dev"
        },
        AuditOutcome::ConfirmationApproved,
        &serde_json::json!({
            "pending_id": pending_id,
            "resolution": resolution,
            "call": built.summary_json,
        })
        .to_string(),
        None,
        None,
        None,
        None,
    );

    // Execute on the target the caller requested when the review was queued (legacy rows default
    // to dev). Mainnet authorization (non-dev signer + active mandate, not paused) is re-checked
    // inside execute.
    let core = confirmed_core(pending_id, sim.sim_receipt.id.clone(), target);
    // What the person approved, in the review's own words: saved with the send.
    crate::writes::sent_words::keep_line(
        &core.sim_receipt,
        &crate::owner::needs_you::review_words(
            &pending,
            &cfg.chain,
            &crate::owner::needs_you::CtxLookup(ctx),
        ),
        chrono::Utc::now().timestamp(),
    );
    // The approval path gates too. The queued call was gated when proposed, but a review window is
    // minutes to hours long and these facts change by transaction (a route can be de-registered, a
    // mode can change, an operator can be removed). Scoped to the call's own lane it is a dozen
    // reads for a bridge, and satisfied answers come from the session cache. It refuses with the
    // same typed, remedy-bearing error the agent path uses.
    if let Err(e) = crate::setup::preflight::gate(ctx, &machine, cfg, lib, &call).await {
        tracing::warn!(
            machine = %machine,
            pending = %pending_id,
            error = %e,
            "an APPROVED action failed its precondition gate at approval time — refusing rather \
             than sending; the preconditions moved after the review was queued"
        );
        let _ = ctx.indexer.lock().unwrap().record_review_event(
            &machine,
            pending_id,
            "ReviewRefused",
            "refused",
            "human_confirmed",
            serde_json::json!({
                "source": resolution.source,
                "reason": e.to_string(),
                "when": "approval time, before signing",
                "note": "the action was approved, but a precondition it needs is no longer \
                         satisfied. Nothing was sent.",
            }),
            chrono::Utc::now().timestamp(),
        );
        record_operation_outcome(&exec_ctx, &machine, &core, &call, Err(&e));
        return Err(e);
    }
    // The last check before the send: a review given back or rejected since the claim is not sent.
    // From here on the run's own outcome decides the review's status.
    if !ctx.indexer.lock().unwrap().renew_claim(
        pending_id,
        claimed,
        chrono::Utc::now().timestamp(),
    )? {
        *unsent_claim = None;
        return Err(Error::InvalidParams(format!(
            "pending confirmation `{pending_id}` was rejected or taken back before it was sent — \
             nothing was sent by this call"
        )));
    }
    *unsent_claim = None;
    let _ = ctx.indexer.lock().unwrap().record_review_event(
        &machine,
        pending_id,
        "ReviewExecuting",
        "executing",
        "human_confirmed",
        serde_json::json!({ "source": resolution.source }),
        chrono::Utc::now().timestamp(),
    );
    let sent_from_ms = now_unix_ms();
    let mut result = run_execute(
        &exec_ctx,
        &machine,
        cfg,
        lib,
        &built,
        &core,
        Some(&policy),
        &sim.operating_mode,
        sim.gas_budget.as_ref(),
        None,
        core_perp::only_closes(cfg, &built, &sim),
    )
    .await;
    // An approved HyperCore order is recorded like one sent without a review: the order block goes
    // into the result and the stored row, so the Hyperliquid order check claims its fills as
    // Orbit's and the order-slot check sees its id. Without it every approved order read as one
    // Orbit didn't send and stopped Orbit's key.
    if let Ok(r) = &mut result
        // A withdraw or class transfer is not an order and carries no order block.
        && transfer_plan
            .as_ref()
            .is_none_or(|p| core_transfer::keeps_order_block(&p.kind))
        && let Some(block) = core_order_block(sim.core_writer.as_ref(), cfg.safe, &r.status)
    {
        r.core_order = Some(block);
        persist_core_order(&exec_ctx.indexer.lock().unwrap(), r);
    }
    if let Ok(r) = &result
        && let Some(sent) =
            core_order_sent(sim.core_writer.as_ref(), cfg.safe, &r.status, sent_from_ms)
    {
        persist_core_order_sent(&exec_ctx.indexer.lock().unwrap(), &r.idempotency_key, &sent);
    }
    if let Err(Error::BroadcastUnknown(_)) = &result {
        persist_lost_answer_order(
            &exec_ctx.indexer,
            sim.core_writer.as_ref(),
            cfg.safe,
            &core.idempotency_key,
            sent_from_ms,
        );
    }
    // The owner-approved path lands in the operations ledger too: `record_operation_outcome` is
    // otherwise reachable only through `execute_with_policy`, which this path bypasses (policy was
    // already evaluated when the review was queued). Without a row, an approved execution that
    // dropped or crashed would be invisible to `list_incomplete_operations` and
    // `reconcile_pending`. The ReviewEvent trail is a different ledger the reliability spine does not read.
    let ledger_outcome; // keeps the adapted Ok value alive for the borrow
    record_operation_outcome(
        &exec_ctx,
        &machine,
        &core,
        &call,
        match &result {
            Ok(r) => {
                ledger_outcome = ExecOutcome::Executed(r.clone());
                Ok(&ledger_outcome)
            }
            Err(e) => Err(e),
        },
    );
    if let (Ok(r), Some(note)) = (&mut result, approval_requote) {
        let mut n = r.notes.take().unwrap_or_else(|| serde_json::json!({}));
        n["requote"] = serde_json::json!(note);
        r.notes = Some(n);
    }
    // Judged only now, with the send already on record: a run cut short here leaves the review
    // `executing`, and `sent_review` gives it the send's status (stranded sweep, next approval).
    let core_headline = match &mut result {
        Ok(r) => {
            confirm_on_core(
                &exec_ctx,
                &machine,
                cfg,
                &call,
                target,
                transfer_plan.as_ref(),
                r,
            )
            .await
        }
        Err(_) => None,
    };
    let done = chrono::Utc::now().timestamp();
    match &result {
        Ok(r) => {
            // The pending row's terminal status follows the tx outcome: success → executed; reverted →
            // failed (not budget-charged); dropped → dropped, conservatively charged, reconciled by the
            // poller. The match is exhaustive: an unrecognised status must not inherit the success verdict.
            //
            // `broadcast_pending` and `unresolved` deliberately avoid the word `pending`, which in this
            // vocabulary means "awaiting the owner's approval" (get_confirmation expires those).
            let (status, kind) = match r.status.as_str() {
                "success" => ("executed", "ReviewExecuted"),
                "reverted" => ("failed", "ReviewFailed"),
                "dropped" => ("dropped", "ReviewDropped"),
                "pending" => ("broadcast_pending", "ReviewBroadcastPending"),
                _ => ("unresolved", "ReviewUnresolved"),
            };
            let mut ev = serde_json::json!({
                "tx_hash": r.tx_hash,
                "execution_status": core_headline.unwrap_or(&r.status),
                "gas_used": r.gas_used,
                "block": r.block,
            });
            // Each unsettled outcome carries its own advice, since the review surface is where an owner
            // reads what to do next.
            if let Some(advice) = crate::broadcast_outcome::remediation(&r.status) {
                ev["remediation"] = serde_json::Value::String(advice.into());
            }
            if let Some(err) = &r.error {
                ev["reason"] = serde_json::to_value(err).unwrap_or_default();
            }
            // The review was sent (`executed`), and its result says whether Hyperliquid confirmed it.
            let mut shown = r.clone();
            if let Some(headline) = core_headline {
                shown.status = headline.to_owned();
            }
            {
                // Lexical scope: the store guard must end before the await below (async Send analysis ignores explicit drop()).
                let guard = ctx.indexer.lock().unwrap();
                guard.set_pending_status(
                    pending_id,
                    status,
                    Some(&serde_json::to_string(&shown).unwrap_or_default()),
                )?;
                let _ = guard
                    .record_review_event(&machine, pending_id, kind, "result", "system", ev, done);
            }
            // Spend/cadence was reserved before send from the exact fresh policy result, including
            // pending/unknown response outcomes.
            breaker::record_observation(&exec_ctx, &machine, cfg, r, &sim).await;
        }
        Err(e) => {
            // Whatever the error says, the send's own row decides whether something may be out. A
            // ledger that doesn't answer proves nothing.
            // A signed send that was given up counts as well, while it can still arrive.
            let may_be_out = !matches!(
                crate::writes::execute::may_be_out(&exec_ctx.indexer, pending_id),
                Ok(None)
            );
            let guard = ctx.indexer.lock().unwrap();
            // An unknown send outcome is `unresolved`, with the same advice the agent route gives:
            // the send may still land, so the review never reads as failed.
            let (status, kind) = if may_be_out {
                ("unresolved", "ReviewUnresolved")
            } else {
                review_status_after_error(e)
            };
            guard.set_pending_status(pending_id, status, Some(&e.to_string()))?;
            let mut ev = serde_json::json!({ "phase": "execution", "reason": e.to_string() });
            if status == "unresolved" {
                ev["remediation"] = crate::writes::execute::UNCERTAIN_NEXT.into();
            }
            let _ =
                guard.record_review_event(&machine, pending_id, kind, status, "system", ev, done);
        }
    }
    // As on the direct path: the headline follows Core, and the ledger keeps the Core block.
    if let (Ok(r), Some(headline)) = (&mut result, core_headline) {
        r.status = headline.to_owned();
        persist_core_transfer(&exec_ctx, r);
    }
    result
}

/// What is governing this safe right now: the one resolution every read surface reports from.
/// Under G1 it is the projection (`project_for_action`), the same object the engine evaluates.
/// The only place a [`GovernanceStamp`] is built (guard:
/// `the_governance_stamp_has_exactly_one_producer`).
/// The mode this safe's snapshot last reported, defaulting to the conservative `OPEN` (which
/// requires review thresholds) when unknown. One expression, so a surface resolves the mode the
/// same way as the mandate lookup it feeds.
/// Whether `need` more actions fit the governing mandate's hourly cadence for `machine` now, counted
/// as the policy gate counts them (same rows, per Safe or fleet-wide as the document means).
/// `Ok(None)`: they fit, or no mandate limits them. `Ok(Some((t, limit)))`: they fit from unix
/// time `t`, under a limit of `limit` an hour.
pub(crate) fn hourly_room(
    ctx: &PipelineCtx,
    machine: &str,
    need: u64,
    now: i64,
) -> Result<Option<(i64, u64)>> {
    let Some((m, _)) = governing_mandate(ctx, machine, &operating_mode_for(ctx, machine)) else {
        return Ok(None);
    };
    let limit = m.cadence.max_actions_per_hour as u64;
    let fleet_wide = cadence_is_fleet_wide(ctx);
    let times = ctx
        .indexer
        .lock()
        .unwrap()
        .execution_times_since((!fleet_wide).then_some(machine), now - 3_600)?;
    Ok(free_from(&times, limit, need).map(|t| (t, limit)))
}

/// From the counted actions' times (oldest first), when `need` more fit under `limit` an hour:
/// `None` now; otherwise when enough of the oldest have left the rolling hour.
pub(crate) fn free_from(times: &[i64], limit: u64, need: u64) -> Option<i64> {
    let used = times.len() as u64;
    if used + need <= limit {
        return None;
    }
    // This many of the oldest must leave the window first.
    let leave = (used + need).saturating_sub(limit) as usize;
    times
        .get(leave.saturating_sub(1))
        .map(|t| t + 3_600)
        .or(Some(i64::MAX))
}

pub fn operating_mode_for(ctx: &PipelineCtx, machine: &str) -> String {
    ctx.indexer
        .lock()
        .unwrap()
        .latest_snapshot(machine)
        .ok()
        .flatten()
        .and_then(|row| {
            serde_json::from_str::<serde_json::Value>(&row.guardrails_json)
                .ok()
                .and_then(|g| g["operating_mode"].as_str().map(String::from))
        })
        .unwrap_or_else(|| "OPEN".to_string())
}

pub fn governing_mandate(
    ctx: &PipelineCtx,
    machine: &str,
    operating_mode: &str,
) -> Option<(crate::policy::mandate::Mandate, GovernanceStamp)> {
    governing_mandate_from(&ctx.mandates, &ctx.settings, machine, operating_mode)
}

/// The ctx-free core of [`governing_mandate`]: `execute` holds the registry and settings but no
/// `PipelineCtx`. One resolution; everything joins it.
pub fn governing_mandate_from(
    mandates: &crate::policy::MandateRegistry,
    settings: &crate::settings::Settings,
    machine: &str,
    operating_mode: &str,
) -> Option<(crate::policy::mandate::Mandate, GovernanceStamp)> {
    let schema = mandates.schema_state();
    // A mixed fleet is refused at evaluation; a surface must not pretend one half of it is governing.
    if matches!(schema, crate::policy::g1_runtime::SchemaState::Mixed { .. }) {
        return None;
    }
    if matches!(schema, crate::policy::g1_runtime::SchemaState::Global)
        && let Some(g) = mandates.active_global()
    {
        // A Safe the document does not name (not set up yet, so outside coverage) is governed by nothing.
        if !crate::policy::g1_runtime::names_safe(&g, machine) {
            return None;
        }
        return g1_rules(&g, settings, machine);
    }
    mandates.active_per_chain(machine, operating_mode).map(|m| {
        // The per-chain schema records activation as a timestamp, not a recovered address: its
        // activation route never persisted a signer, so `activated_by: null` is the honest answer.
        let stamp = GovernanceStamp {
            schema: "per_chain".into(),
            version: m.mandate.version,
            enforced: true,
            activated_by: None,
            activation_keccak: None,
            provenance: m
                .mandate
                .activated_at
                .clone()
                .map(|at| format!("per-chain mandate activated {at}"))
                .unwrap_or_else(|| "per-chain mandate (no activation recorded)".to_string()),
        };
        (m, stamp)
    })
}

/// The G1 document's per-action rules for `machine`, with the stamp that says who signed them.
/// One construction for `governing_mandate_from` and `mixed_exit_rules`.
fn g1_rules(
    g: &crate::policy::global::GlobalMandate,
    settings: &crate::settings::Settings,
    machine: &str,
) -> Option<(crate::policy::mandate::Mandate, GovernanceStamp)> {
    let cfg = settings.machines.get(machine)?;
    // Who authorized these caps travels with the answer.
    let stamp = GovernanceStamp {
        schema: "g1".into(),
        version: g.mandate.version,
        enforced: true,
        activated_by: g.mandate.activated_by.clone(),
        activation_keccak: g.mandate.activation_keccak.clone(),
        provenance: g.provenance(),
    };
    let mut projected = crate::policy::g1_runtime::project_for_action(g, &cfg.chain, machine);
    projected.g1_overlay_scope_error =
        crate::policy::overlay_scope::validate_settings(g, settings).err();
    Some((projected, stamp))
}

/// The rules an exit is decided under while the fleet is mixed; `None` unless it is. The signed
/// G1 document, projected for `machine`, for every Safe on either side; a per-chain document is
/// not consulted while a G1 document is in force, and its caps can only make an exit stricter.
/// Only `policy_for` (and the two gates that must let that exit reach it) use this; surfaces
/// keep reporting no governance for a mixed fleet.
pub fn mixed_exit_rules(
    mandates: &crate::policy::MandateRegistry,
    settings: &crate::settings::Settings,
    machine: &str,
) -> Option<(crate::policy::mandate::Mandate, GovernanceStamp)> {
    if !matches!(
        mandates.schema_state(),
        crate::policy::g1_runtime::SchemaState::Mixed { .. }
    ) {
        return None;
    }
    g1_rules(&mandates.active_global()?, settings, machine)
}

/// What a mixed fleet still runs, by the engine's own classification
/// (`policy::engine::classify`): an "exit". That covers position decreases (withdraw, repay,
/// close), reduce-only Core orders, and a swap into the accounting token. Any other swap is an
/// "increase", a receive-only harvest is "neutral", and an unknown direction is never an exit.
pub fn mixed_fleet_permits(classification: &str) -> bool {
    classification == "exit"
}

/// What governs the FLEET, as one stamp; `None` when the fleet is not governed as a fleet.
///
/// It asks `governing_mandate` for every configured safe and returns a stamp only when they all
/// give the same answer. Under G1 one document governs every safe, so the stamps are identical;
/// under the per-chain schema they differ by version, which is not a fleet-level fact.
pub fn fleet_governance(ctx: &PipelineCtx) -> Option<GovernanceStamp> {
    // The Safes coverage counts. A configured Safe whose setup has not started cannot act and is
    // governed by nothing; it must not blank the limits that govern the rest. Read-only display:
    // proposals and approval keep `configured_safes()`.
    let safes = ctx.mandates.coverage();
    let mut stamps = safes.iter().map(|s| {
        // Per safe, because the per-chain lookup validates against it: a single-safe fleet in FENCED
        // mode is governed, and asking with a guessed mode would report it as unenforced.
        governing_mandate(ctx, s, &operating_mode_for(ctx, s)).map(|(_, stamp)| stamp)
    });
    let first = stamps.next().flatten()?;
    for other in stamps {
        if other.as_ref() != Some(&first) {
            return None;
        }
    }
    Some(first)
}

/// The breaker line when the NAV its loss limit is a share of couldn't be read (agent-facing;
/// the owner page's hold reads the ledger).
pub const BREAKER_UNVERIFIABLE: &str = "circuit breaker: can't be checked just now, because the \
     portfolio value couldn't be read; it is checked again when the value is read or an action \
     is evaluated";

/// [`BREAKER_UNVERIFIABLE`] while a recorded trip is still open, so the agent doesn't try what
/// that trip refuses.
pub const BREAKER_UNVERIFIABLE_OPEN_TRIP: &str = "circuit breaker: a loss-check trip is open, so \
     increases and outbound swaps are refused while it stands; exits into the accounting currency \
     still run. Whether it can clear can't be checked just now, because the portfolio value \
     couldn't be read";

/// The charge second behind the first time room comes back. A time that can't be read is left out;
/// what is left today has its own reading and stays.
fn first_free(frees: std::result::Result<Vec<(i64, U256)>, String>) -> Option<i64> {
    match frees {
        Ok(frees) => frees.first().map(|(at, _)| at - 86_400),
        Err(e) => {
            tracing::warn!(error = %e, "when the daily limit frees up couldn't be read");
            None
        }
    }
}

/// Said when what is left of the daily limit can't be read. Without the reason, which can change
/// from one reading to the next: every new text in the warnings becomes an event.
pub const DAY_UNREAD: &str = "Orbit couldn't check how much of the daily limit is left, because the \
     spending of the last 24 hours couldn't be read in full. Actions that add money are refused \
     until it can be; exits still run.";

/// Compact policy block for get_portfolio. Spends are stored in accounting-ccy raw units, so
/// the cap is parsed at the machine's real ccy decimals; this costs provider round-trips (the
/// accounting currency and its decimals: up to two eth_calls, only on machines with a mandate).
pub async fn portfolio_policy_block(
    ctx: &PipelineCtx,
    machine: &str,
    cfg: &MachineConfig,
    operating_mode: &str,
    // The currency read gets at most this (`None`: its own limits); cut off, the scale is unknown,
    // as when the read fails.
    read_limit: Option<std::time::Duration>,
) -> serde_json::Value {
    let Some((m, stamp)) = governing_mandate(ctx, machine, operating_mode) else {
        let mut out = serde_json::Map::new();
        out.insert("active".into(), false.into());
        GovernanceStamp::absent(&mut out);
        return serde_json::Value::Object(out);
    };
    let now = chrono::Utc::now().timestamp();
    // Resolved before the indexer lock, as `counters_for` does.
    let fleet_wide = cadence_is_fleet_wide(ctx);
    let (pending, pending_reviews, actions_hour, actions_day) = {
        let guard = ctx.indexer.lock().unwrap();
        // Visible pending reviews (compact: the doc has a 4KB budget).
        let reviews: Vec<serde_json::Value> = guard
            .list_pending(Some(machine), now)
            .unwrap_or_default()
            .into_iter()
            .take(5)
            .map(|r| {
                serde_json::json!({
                    "pending_id": r.id,
                    "mode": r.mode,
                    "resolve_after": r.resolve_after,
                    "expires_unix": r.expires_unix,
                    "reason": r.reason.chars().take(120).collect::<String>(),
                })
            })
            .collect();
        // These are counts an operator reads to decide whether anything is waiting on them: a failed
        // query must not render as `0`. `None` becomes the `unverifiable` sentinel below.
        (
            guard.count_pending_confirmations(machine, now).ok(),
            reviews,
            // The count the binding check makes, in the scope it makes it (every Safe under the signed G1 limits).
            if fleet_wide {
                guard.executions_since_all(now - 3_600).ok()
            } else {
                guard.executions_since(machine, now - 3_600).ok()
            },
            if fleet_wide {
                guard.executions_since_all(now - 86_400).ok()
            } else {
                guard.executions_since(machine, now - 86_400).ok()
            },
        )
    };
    let view = ctx.staleness.feed_view(machine, None);
    let feed_age = view.age_s;
    let tier = crate::policy::effective_tier(&m, view);
    let ccy_decimals = match ctx.providers.get(&cfg.chain) {
        Ok(p) => {
            let read = async { ccy_context(p, cfg.module).await.map(|(_, d)| d).ok() };
            match read_limit {
                None => read.await,
                Some(l) => tokio::time::timeout(l, read).await.ok().flatten(),
            }
        }
        Err(_) => None,
    };
    // As the check of an action counts it. A day that can't be read in full shows no figure.
    let limit =
        ccy_decimals.and_then(|d| Some((d, parse_amount(&m.caps.daily_deployment, d).ok()?)));
    let mut day_unread = false;
    let mut remaining_raw = None;
    let mut frees_from = None;
    if let Some((d, cap)) = limit {
        match day_used(ctx, machine, d, now) {
            Ok(used) => {
                remaining_raw = Some(cap.saturating_sub(used));
                frees_from = first_free(day_frees_up(ctx, machine, d, cap, now, 1));
            }
            Err(e) => {
                tracing::warn!(machine, error = %e, "what is left of the daily limit couldn't be read");
                day_unread = true;
            }
        }
    }
    let remaining = ccy_decimals
        .zip(remaining_raw)
        .map(|(d, r)| crate::portfolio::humanize_u256(r, d));

    // Derived state: anything the engine can compute from numbers it already holds is surfaced
    // proactively, never left for the agent to discover by subtraction on a deny message.
    let mut derived = derive_policy_state(
        &m,
        remaining_raw,
        ccy_decimals,
        frees_from,
        actions_hour,
        actions_day,
        feed_age,
        now,
    );
    derived["budget_scope"] = serde_json::json!(if ctx.mandates.active_global().is_some() {
        "all_safes"
    } else {
        "this_safe"
    });
    if day_unread && let Some(w) = derived["warnings"].as_array_mut() {
        w.push(serde_json::json!(DAY_UNREAD));
    }
    // Which actions the cadence counts, so a reader of one Safe's figure knows it is every Safe's
    // when the limits are fleet-wide.
    if let Some(cadence) = derived.get_mut("cadence").and_then(|c| c.as_object_mut()) {
        cadence.insert(
            "scope".into(),
            serde_json::json!(if fleet_wide { "all_safes" } else { "this_safe" }),
        );
        if fleet_wide {
            cadence.insert(
                "scope_note".into(),
                serde_json::json!(CADENCE_ALL_SAFES_NOTE),
            );
        }
    }
    if let Some(reason) = &m.g1_overlay_scope_error {
        derived["overlay_scope"] = serde_json::json!({"state":"unresolved","reason":reason});
        if let Some(warnings) = derived.get_mut("warnings").and_then(|v| v.as_array_mut()) {
            warnings.push(serde_json::json!(reason));
        }
    }

    // Circuit breaker: state + trip evidence live in `derived`, and warned/tripped conditions join
    // the warnings list so transitions emit DerivedStateChanged events. NAV for the cumulative
    // threshold comes from the latest snapshot when parseable.
    let nav_raw = ccy_decimals.and_then(|d| {
        let snap = ctx
            .indexer
            .lock()
            .unwrap()
            .latest_snapshot(machine)
            .ok()
            .flatten()?;
        crate::portfolio::Signed::parse_humanized(&snap.nav, d).ok()
    });
    // Curator feed: staleness and severity already bind via the engine; these warnings surface the
    // things that don't block: an unpublished exit-capacity estimate, a self-issued rating, a
    // position the curator stopped covering. One block per governing package feed (packages only;
    // there is no implicit whole-rootfile governor).
    let machine_feeds = ctx.feed.machine_feeds(machine);
    if !machine_feeds.is_empty()
        && let Some(w) = derived["warnings"].as_array_mut()
    {
        for (pkg, feed) in &machine_feeds {
            let df_max_age = 900;
            let label = format!(" [{pkg}]");
            if let Some(l) = &feed.lapsed {
                w.push(serde_json::json!(l.warning()));
            }
            if feed.last_success_unix.is_none() {
                w.push(serde_json::json!(format!(
                    "curator feed{label}: no verified payload ever fetched — risk_status and capacity rules have no input"
                )));
            } else if feed.age_s(now).is_some_and(|a| a > df_max_age) {
                // Same wording as get_market_context.
                w.push(serde_json::json!(format!(
                    "curator feed{label}: {}.",
                    crate::feed::receipt_age_warning(
                        feed.age_s(now).unwrap_or_default(),
                        df_max_age,
                        // This guard applies Orbit's default without the package's declared value.
                        None,
                    )
                )));
            }
            for (pid, p) in &feed.positions {
                if p.self_issued {
                    w.push(serde_json::json!(format!(
                        "position {pid}: the curator rates its own product (self_issued). A disclosure to mention to the user; there is no on-chain cross-check of the rate, and the curator's market data is what Orbit uses."
                    )));
                }
                // `exit_words` isn't here: it carries a time and a count, and every new text in this
                // list becomes an event. get_market_context and the simulation say it.
                if p.liquidity
                    .as_ref()
                    .and_then(|l| l.exit_capacity_24h.as_ref())
                    .is_none()
                {
                    w.push(serde_json::json!(format!(
                        "position {pid}: no 24h exit-capacity estimate published — the exit-capacity gate passes unchecked"
                    )));
                }
            }
            for pid in feed.first_absence_unix.keys() {
                // A position this package declares without curator data is not held for the
                // feed's silence, so the warning does not apply while its status is normal.
                if feed.last_severity_for(pid) == crate::feed::Severity::Normal
                    && ctx
                        .provenance
                        .read()
                        .unwrap()
                        .get(machine)
                        .is_some_and(|p| p.declares_no_market_data(pid, pkg))
                {
                    continue;
                }
                w.push(serde_json::json!(format!(
                    "position {pid}{label}: {}",
                    crate::policy::engine::NOT_COVERED_SENTENCE
                )));
            }
        }
    }
    let pkg_feeds: serde_json::Map<String, serde_json::Value> = machine_feeds
        .iter()
        .map(|(p, f)| {
            (
                p.clone(),
                serde_json::json!({
                    "age_s": f.age_s(now),
                    "positions": f.positions.len(),
                    "refused_schema": f.refused_schema,
                    "discarded": f.discarded,
                }),
            )
        })
        .collect();
    if !pkg_feeds.is_empty() {
        derived["package_feeds"] = serde_json::Value::Object(pkg_feeds);
    }

    // Without a NAV (the currency or the saved reading couldn't be read, or the read tool's
    // deadline cut the read off) the breaker is not evaluated here: evaluating it without its
    // cumulative-loss limit, and doing its ledger bookkeeping on that, would auto-clear real trips.
    // It says it can't be checked; the next read with a NAV, or the engine on the next action, evaluates it.
    let breaker = if nav_raw.is_none() && m.circuit_breaker_enabled() {
        let open = ctx
            .indexer
            .lock()
            .unwrap()
            .latest_breaker_trip(machine)
            .ok()
            .flatten()
            .filter(|t| t.cleared_unix.is_none());
        let reason = if open.is_some() {
            BREAKER_UNVERIFIABLE_OPEN_TRIP
        } else {
            BREAKER_UNVERIFIABLE
        };
        derived["breaker"] = serde_json::json!({
            "state": "unverifiable",
            "open_trip": open.is_some(),
            "reason": reason,
        });
        if open.as_ref().is_some_and(|t| t.escalated) {
            derived["breaker"]["owner_reset_required"] = serde_json::Value::Bool(true);
        }
        if let Some(w) = derived["warnings"].as_array_mut() {
            w.push(serde_json::json!(reason));
        }
        None
    } else {
        Some(breaker_for(ctx, machine, &m, nav_raw, now))
    };
    if let Some(breaker) = breaker {
        match breaker {
            Ok(Some(status)) => {
                derived["breaker"] =
                    crate::policy::bleed::display_state(&status.state, ccy_decimals);
                if status.owner_reset_required {
                    derived["breaker"]["owner_reset_required"] = serde_json::Value::Bool(true);
                }
                if let Some(w) = derived["warnings"].as_array_mut() {
                    match &status.state {
                        crate::policy::bleed::BleedState::Warned {
                            bleeding_in_window,
                            last_ref,
                        } => {
                            w.push(serde_json::json!(format!(
                            "circuit breaker: {bleeding_in_window} bleeding action(s) in the detection window (last: {last_ref})"
                        )));
                        }
                        crate::policy::bleed::BleedState::Tripped { evidence } => {
                            w.push(serde_json::json!(format!(
                            "circuit breaker TRIPPED ({}): increases and outbound swaps are denied; exits into the accounting currency remain allowed{}",
                            evidence.reason,
                            if status.owner_reset_required { " — OWNER RESET REQUIRED (escalated re-trip)" } else { "" },
                        )));
                        }
                        crate::policy::bleed::BleedState::Ok => {}
                    }
                    // Positions held because an action on them could not be checked for loss.
                    if let Ok(holds) = breaker::unmeasured_holds(&ctx.indexer, machine) {
                        for h in holds {
                            let (why, lifts) = crate::policy::engine::LossHold {
                                ref_id: h.ref_id,
                                owner_reset_only: h.owner_reset_only,
                                remeasure_only: h.remeasure_only,
                            }
                            .explain();
                            w.push(serde_json::json!(format!(
                                "position {}: {why}. {lifts}",
                                h.position_id
                            )));
                        }
                    }
                }
            }
            Ok(None) => {
                derived["breaker"] =
                    serde_json::json!({"state":"disabled","source":"signed_global_mandate"});
            }
            Err(e) => tracing::debug!(machine, error = %e, "breaker status unavailable"),
        }
    }
    emit_derived_transitions(ctx, machine, &derived);

    let mut out = serde_json::Map::new();
    out.insert("active".into(), true.into());
    // `mandate_version` / `schema` / `enforced` / `provenance` are rendered from the one stamp, so
    // this surface cannot describe governance differently from the evaluation record next to it.
    stamp.embed(&mut out);
    let rest = serde_json::json!({
        "remaining_daily_budget": remaining,
        "staleness_tier": tier,
        "pending_confirmations": count_or_unknown(pending),
        "pending_reviews": pending_reviews,
        "policy_is_primary": operating_mode != "WALLED",
        "derived": derived,
    });
    if let serde_json::Value::Object(rest) = rest {
        out.extend(rest);
    }
    serde_json::Value::Object(out)
}

/// Render a count that may not have been readable: a number when known, the `unverifiable`
/// sentinel when not. Never `0`, which is indistinguishable from a genuine zero.
/// What a fleet-wide cadence count is, in plain words.
pub(crate) const CADENCE_ALL_SAFES_NOTE: &str = "Your limits count actions across all your Safes together, so this number is the same on each Safe.";

fn count_or_unknown(v: Option<u64>) -> serde_json::Value {
    match v {
        Some(n) => serde_json::json!(n),
        None => serde_json::json!(crate::truth::UNVERIFIABLE),
    }
}

/// Pure derived-state computation — see portfolio_policy_block.
pub fn derive_policy_state(
    m: &crate::policy::Mandate,
    remaining_daily_raw: Option<U256>,
    ccy_decimals: Option<u8>,
    oldest_charge_ts: Option<i64>,
    // `None` = the ledger could not be counted. A cadence rail cannot be reported as "0 used" on a
    // failed query. The binding gate is `counters_for`, which propagates the error; this surface
    // says `unverifiable`.
    actions_last_hour: Option<u64>,
    actions_last_day: Option<u64>,
    feed_age_s: Option<u64>,
    _now: i64,
) -> serde_json::Value {
    let mut warnings: Vec<String> = Vec::new();
    let budget_reset_unix = oldest_charge_ts.map(|t| t + 86_400);

    // A mandate activated while the decimals read was down carries an unvalidated notice. Surface
    // it until a successful read settles the question.
    match (&m.mandate.caps_unvalidated, ccy_decimals) {
        // The read works now and the caps are fine: the notice is stale, and saying so closes the loop.
        (Some(_), Some(d)) if crate::policy::mandate::cap_parse_failure(m, d).is_none() => {
            warnings.push(format!(
                "mandate caps were activated WITHOUT validation against this safe's accounting decimals, but they check out now at {d} decimals — the notice is stale and clears on the next activation or mandate edit"
            ));
        }
        // Still cannot read them: the question is still open, and the engine is the only thing between
        // an unenforceable cap and an unbounded action.
        (Some(note), None) => warnings.push(format!("mandate caps remain UNVALIDATED: {note}")),
        _ => {}
    }

    // First, because it explains every other field being empty. The engine denies on this; the
    // agent has to be able to say why.
    if let Some((field, why)) =
        ccy_decimals.and_then(|d| crate::policy::mandate::cap_parse_failure(m, d))
    {
        warnings.push(format!(
            "MANDATE UNENFORCEABLE: `{field}` does not parse at this safe's accounting decimals ({}): {why}. \
             Every action is being DENIED until the mandate is corrected — this is not a budget problem, \
             and the empty budget figures below are a consequence, not the cause. Fix: re-run \
             propose_global_mandate with an amount the accounting currency can represent, \
             and have the owner sign it.",
            ccy_decimals.map(|d| d.to_string()).unwrap_or_else(|| "unknown".into())
        ));
    }

    if let (Some(d), Some(remaining)) = (ccy_decimals, remaining_daily_raw) {
        let hm = |v: U256| crate::portfolio::humanize_u256(v, d);
        if let Some(review) = m.effective_review()
            && let Ok(above) = parse_amount(&review.above_per_tx, d)
            && remaining < above
        {
            warnings.push(format!(
                        "review rail unreachable: remaining daily budget {} < review.above_per_tx {} — every action that would need review now exceeds the daily cap and will be denied instead of queued{}",
                        hm(remaining),
                        hm(above),
                        budget_reset_unix
                            .map(|t| format!("; budget frees up at unix {t}"))
                            .unwrap_or_default(),
                    ));
        }
        if let Ok(per_tx) = parse_amount(&m.caps.per_tx, d) {
            if remaining < per_tx {
                warnings.push(format!(
                    "per-tx cap clamped by budget: caps.per_tx {} > remaining daily {} — the effective max action size is the remainder",
                    hm(per_tx),
                    hm(remaining),
                ));
            } else if remaining < per_tx.saturating_mul(U256::from(2u64)) {
                // A two-step deployment (swap + redeposit) charges the daily budget twice, once per
                // transaction. Warn while a single max-size action still fits but its pair would not.
                warnings.push(format!(
                    "two-step headroom: remaining daily budget {} covers one max-size action ({}) but NOT a \
                     swap-then-redeposit pair — each leg charges the budget separately (conservative by design; \
                     see docs/mandate.md). Size a planned DCA hop at most half the remainder{}",
                    hm(remaining),
                    hm(per_tx),
                    budget_reset_unix
                        .map(|t| format!(", or wait for the budget reset at unix {t}"))
                        .unwrap_or_default(),
                ));
            }
        }
    }
    match actions_last_hour {
        Some(n) if n >= m.cadence.max_actions_per_hour as u64 => warnings.push(format!(
            "hourly cadence exhausted ({}/{}) — actions deny until the rolling hour frees a slot; exits that reduce a position still run",
            n, m.cadence.max_actions_per_hour
        )),
        None => warnings.push(
            "hourly cadence usage could not be read from the ledger — headroom is UNKNOWN, not \
             full; the binding check runs at evaluation time and will refuse rather than guess"
                .to_string(),
        ),
        _ => {}
    }
    match actions_last_day {
        Some(n) if n >= m.cadence.max_actions_per_day as u64 => warnings.push(format!(
            "daily cadence exhausted ({}/{})",
            n, m.cadence.max_actions_per_day
        )),
        None => warnings.push(
            "daily cadence usage could not be read from the ledger — headroom is UNKNOWN, not full"
                .to_string(),
        ),
        _ => {}
    }
    let staleness_next = feed_age_s.map(|age| {
        let l1 = m.staleness.l1_after_s;
        let l2 = m.staleness.l2_after_s;
        if age < l1 {
            serde_json::json!({ "next_tier": "L1", "in_s": l1 - age, "effect": crate::policy::l1_staleness_effect() })
        } else if age < l2 {
            serde_json::json!({ "next_tier": "L2", "in_s": l2 - age, "effect": crate::policy::l2_staleness_effect() })
        } else {
            serde_json::json!({ "next_tier": null, "in_s": null, "effect": "already at L2" })
        }
    });

    serde_json::json!({
        "warnings": warnings,
        "budget_reset_unix": budget_reset_unix,
        "cadence": {
            "hour_used": count_or_unknown(actions_last_hour),
            "hour_max": m.cadence.max_actions_per_hour,
            "day_used": count_or_unknown(actions_last_day),
            "day_max": m.cadence.max_actions_per_day,
        },
        "staleness_transition": staleness_next,
    })
}

/// Write an event row whenever the derived warning-set changes (rail becomes unreachable or
/// reachable again); transitions are audit-relevant.
fn emit_derived_transitions(ctx: &PipelineCtx, machine: &str, derived: &serde_json::Value) {
    use std::collections::HashMap;
    use std::sync::{Mutex as StdMutex, OnceLock};
    static LAST: OnceLock<StdMutex<HashMap<String, String>>> = OnceLock::new();
    let fingerprint = derived["warnings"].to_string();
    let map = LAST.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap();
    let prev = guard.insert(machine.to_string(), fingerprint.clone());
    if prev.as_deref() == Some(fingerprint.as_str())
        || (prev.is_none() && derived["warnings"].as_array().is_none_or(|w| w.is_empty()))
    {
        return;
    }
    let now = chrono::Utc::now().timestamp();
    let _ = ctx
        .indexer
        .lock()
        .unwrap()
        .insert_event(&crate::indexer::EventRow {
            machine: machine.to_string(),
            block: 0,
            tx_hash: format!("derived:{now}"),
            log_index: u64::MAX - 3,
            kind: "DerivedStateChanged".into(),
            initiator: "system".into(),
            payload_json: serde_json::json!({
                "warnings": derived["warnings"],
                "previous": prev.and_then(|p| serde_json::from_str::<serde_json::Value>(&p).ok()),
            })
            .to_string(),
            ts_unix: Some(now),
        });
}

#[cfg(test)]
fn global_counters_for(
    ctx: &PipelineCtx,
    g1: &crate::policy::global::GlobalMandate,
) -> Result<crate::policy::g1_runtime::GlobalSpend> {
    let now = chrono::Utc::now().timestamp();
    let guard = ctx.indexer.lock().unwrap();
    global_counters_at(ctx, g1, now, &DayReads::new(&guard, now))
}

/// Which backend simulate_action runs on ([`simulate_backend`]).
#[cfg(test)]
mod hold_disposition_tests {
    use super::*;
    use crate::indexer::store::{Hold, OperationRow};
    use crate::reliability::status as st;

    fn row(status: &str, probe: bool, updated: i64) -> OperationRow {
        OperationRow {
            id: "k".into(),
            machine: "m".into(),
            kind: "execute".into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: None,
            detail_json: if probe {
                r#"{"broadcast_probe":{"from":"0x1111111111111111111111111111111111111111","chain":"base","nonce":1}}"#.into()
            } else {
                "{}".into()
            },
            created_unix: 1,
            updated_unix: updated,
        }
    }

    /// The hold table, every row. An unreadable ledger after a failed attempt keeps the hold.
    #[test]
    fn the_hold_settles_only_on_what_the_attempt_proved() {
        use AttemptEnd::*;
        use HoldAction::*;
        let probed = row(st::SEND_UNCONFIRMED, true, 2);
        let unsent = row(st::NEVER_BROADCAST, true, 2);
        let refused = row(st::POLICY_DENIED, false, 2);
        let earlier = row(st::SEND_UNCONFIRMED, true, 1);
        let cases: &[(
            Hold,
            AttemptEnd,
            Option<&OperationRow>,
            std::result::Result<Option<&OperationRow>, ()>,
            HoldAction,
        )] = &[
            (Hold::Created, Reverted, None, Ok(Some(&probed)), Discard),
            (Hold::Reused, Reverted, None, Ok(Some(&probed)), Discard),
            (Hold::Created, Sent, None, Ok(Some(&probed)), Commit),
            (
                Hold::Reused,
                Sent,
                Some(&earlier),
                Ok(Some(&probed)),
                Commit,
            ),
            (Hold::Created, Sent, None, Err(()), Commit),
            // Failed before any probe of its own: never sent.
            (Hold::Created, Failed, None, Ok(None), Discard),
            (Hold::Created, Failed, None, Ok(Some(&refused)), Discard),
            (
                Hold::Created,
                Failed,
                Some(&earlier),
                Ok(Some(&earlier)),
                Discard,
            ),
            // Its own probe: the send may have left.
            (Hold::Created, Failed, None, Ok(Some(&probed)), Keep),
            (
                Hold::Created,
                Failed,
                Some(&earlier),
                Ok(Some(&probed)),
                Keep,
            ),
            // Proven never broadcast.
            (Hold::Created, Failed, None, Ok(Some(&unsent)), Discard),
            (
                Hold::Reused,
                Failed,
                Some(&earlier),
                Ok(Some(&unsent)),
                Discard,
            ),
            // A reused hold belongs to an earlier attempt.
            (
                Hold::Reused,
                Failed,
                Some(&earlier),
                Ok(Some(&earlier)),
                Keep,
            ),
            // The ledger could not be read.
            (Hold::Created, Failed, None, Err(()), Keep),
            (Hold::Reused, Failed, Some(&earlier), Err(()), Keep),
        ];
        for (i, (hold, end, before, after, want)) in cases.iter().enumerate() {
            assert_eq!(
                hold_disposition(*hold, *end, *before, *after),
                *want,
                "case {i}: {hold:?} {end:?}"
            );
        }
    }
}

#[cfg(test)]
mod simulate_backend_tests {
    use super::*;

    fn transfer() -> CallSpec {
        CallSpec::Harvest {
            action: "erc20-transfers.transfer.usdc".into(),
            params: Default::default(),
            swap_orders: vec![],
        }
    }

    /// With a mandate governing the Safe, simulate_action runs on the same flow-evidence backend
    /// execute uses (eth_call yields no balance deltas, so governed transfers would be unpriceable).
    #[test]
    fn a_governed_simulate_uses_executes_flow_evidence_backend() {
        let (b, note) = simulate_backend(&transfer(), None, true, SimBackend::Fork);
        assert_eq!(b, SimBackend::Fork);
        assert!(note.is_none());
        let (b, _) = simulate_backend(&transfer(), None, true, SimBackend::Tenderly);
        assert_eq!(b, SimBackend::Tenderly);
        // Ungoverned: nothing is priced, the cheap default stays.
        assert_eq!(
            simulate_backend(&transfer(), None, false, SimBackend::Fork).0,
            SimBackend::EthCall
        );
        // An explicit eth_call on a governed call is not silently kept or
        // silently swapped: it is overridden, and the answer says why.
        let (b, note) = simulate_backend(
            &transfer(),
            Some(SimBackend::EthCall),
            true,
            SimBackend::Fork,
        );
        assert_eq!(b, SimBackend::Fork);
        assert!(note.unwrap().contains("price"));
        // An explicit fork stays.
        assert_eq!(
            simulate_backend(
                &transfer(),
                Some(SimBackend::Fork),
                false,
                SimBackend::Tenderly
            )
            .0,
            SimBackend::Fork
        );
    }
}

/// The harvest direction rule over installed manifests; pure, so every branch of the contract
/// is pinned without a chain.
#[cfg(test)]
mod harvest_direction_tests {
    use super::*;
    use crate::instructions::direction::Direction;
    use crate::packages::provenance::PackageRef;

    fn pkg(id: &str, dirs: &[(&str, &str)], egress: &[&str]) -> PackageRef {
        PackageRef {
            package_id: id.into(),
            has_feed: false,
            directions: dirs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            egress: egress.iter().map(|s| s.to_string()).collect(),
        }
    }
    const T: &str = "ops.transfer_to_address.USDC";

    #[test]
    fn a_declared_egress_direction_is_used() {
        let p = [pkg(
            "dialectic/ops",
            &[("transfer_to_address", "increase")],
            &["transfer_to_address"],
        )];
        assert_eq!(
            harvest_direction(&p, T),
            HarvestDirection::Declared(Direction::Increase)
        );
    }

    #[test]
    fn an_egress_with_no_declared_direction_is_refused_naming_the_verb_and_the_package() {
        let p = [pkg("dialectic/ops", &[], &["transfer_to_address"])];
        match harvest_direction(&p, T) {
            HarvestDirection::Refuse(r) => {
                assert_eq!(r.rule, "direction.undeclared_egress");
                assert_eq!(
                    r.message,
                    "no direction declared for an egress: `dialectic/ops` lists `transfer_to_address` \
                     under `egress` (value leaves the Safe) but no installed manifest declares its \
                     direction — a harvest with no direction would run ungated, so it is refused"
                );
            }
            other => panic!("{other:?}"),
        }
    }

    /// An egress verb declared `neutral` (or `decrease`) by every installed package, agreeing,
    /// passes every disagreement check and would run ungated (neutral) or on the exit arm
    /// (decrease). An egress may be declared exactly one thing: `increase`.
    #[test]
    fn an_egress_declared_anything_but_increase_is_refused_naming_the_value() {
        let neutral = [
            pkg(
                "a/ops",
                &[("transfer_to_address", "neutral")],
                &["transfer_to_address"],
            ),
            pkg("b/ops", &[("transfer_to_address", "neutral")], &[]),
        ];
        match harvest_direction(&neutral, T) {
            HarvestDirection::Refuse(r) => {
                assert_eq!(r.rule, "direction.egress_not_increase");
                assert_eq!(
                    r.message,
                    "an egress may only be declared `increase`: `a/ops` lists `transfer_to_address` \
                     under `egress` (value leaves the Safe) but the installed manifests declare it \
                     Neutral — a Neutral egress would run on the wrong arm (no cap, no review), so \
                     it is refused"
                );
            }
            other => panic!("{other:?}"),
        }
        let decrease = [pkg(
            "a/ops",
            &[("transfer_to_address", "decrease")],
            &["transfer_to_address"],
        )];
        match harvest_direction(&decrease, T) {
            HarvestDirection::Refuse(r) => {
                assert_eq!(r.rule, "direction.egress_not_increase");
                assert_eq!(
                    r.message,
                    "an egress may only be declared `increase`: `a/ops` lists `transfer_to_address` \
                     under `egress` (value leaves the Safe) but the installed manifests declare it \
                     Decrease — a Decrease egress would run on the wrong arm (the exit arm, which \
                     caps skip by design), so it is refused"
                );
            }
            other => panic!("{other:?}"),
        }
        // The egress listing may come from a package that is not the declarer.
        let split = [
            pkg("a/ops", &[], &["transfer_to_address"]),
            pkg("b/strategy", &[("transfer_to_address", "neutral")], &[]),
        ];
        assert!(matches!(
            harvest_direction(&split, T),
            HarvestDirection::Refuse(r) if r.rule == "direction.egress_not_increase"
        ));
        // …and `increase` is the one accepted value.
        let ok = [pkg(
            "a/ops",
            &[("transfer_to_address", "increase")],
            &["transfer_to_address"],
        )];
        assert_eq!(
            harvest_direction(&ok, T),
            HarvestDirection::Declared(Direction::Increase)
        );
    }

    /// Two individually-correct manifests disagreeing as a set. For an egress verb the fallback
    /// (neutral) is the harm: refuse, naming both packages and both directions.
    #[test]
    fn disagreement_on_an_egress_verb_is_refused_naming_both_sides() {
        let p = [
            pkg(
                "a/ops",
                &[("transfer_to_address", "increase")],
                &["transfer_to_address"],
            ),
            pkg("b/strategy", &[("transfer_to_address", "neutral")], &[]),
        ];
        match harvest_direction(&p, T) {
            HarvestDirection::Refuse(r) => {
                assert_eq!(r.rule, "direction.conflicting_egress");
                assert_eq!(
                    r.message,
                    "installed packages DISAGREE on the direction of `transfer_to_address`, which \
                     `a/ops` lists under `egress`: `a/ops` declares Increase, `b/strategy` declares \
                     Neutral — for an egress no side is picked and nothing is inferred, so it is \
                     refused"
                );
            }
            other => panic!("{other:?}"),
        }
        // Order-independent: the egress listing may come from either package.
        let p2 = [
            pkg("b/strategy", &[("transfer_to_address", "neutral")], &[]),
            pkg(
                "a/ops",
                &[("transfer_to_address", "increase")],
                &["transfer_to_address"],
            ),
        ];
        assert!(matches!(
            harvest_direction(&p2, T),
            HarvestDirection::Refuse(_)
        ));
    }

    /// An owner-composed leaf has no manifest, so the machine-level lookup would be Silent, hence
    /// neutral, hence ungated. Orbit is the producer for its own leaves: an egress verb is
    /// `increase`; anything else under `owner:` is refused, never neutral, and the manifest path is
    /// never consulted.
    #[test]
    fn an_owner_composed_leaf_is_an_increase_by_construction_and_fails_closed_off_the_set() {
        use crate::packages::provenance::OwnerLeaf;
        let leaf = OwnerLeaf {
            label: "Binance".into(),
            recipient: alloy::primitives::address!("f39Fd6e51aad88F6F4ce6aB8827279cffFb92266"),
            token: None,
        };
        for verb in [
            "transfer_to_address",
            "unwrap_and_transfer_native",
            "unwrap_and_transfer_native_fixed",
            "unwrap_and_transfer_native_fixed_cooldown",
        ] {
            assert_eq!(
                owner_leaf_direction(&leaf, &format!("ops.{verb}.USDC")),
                HarvestDirection::Declared(Direction::Increase),
                "{verb}"
            );
        }
        match owner_leaf_direction(&leaf, "ops.harvest_rewards.USDC") {
            HarvestDirection::Refuse(r) => {
                assert_eq!(r.rule, "direction.owner_leaf_not_egress");
                assert_eq!(
                    r.message,
                    "an owner-composed leaf may only be an egress verb: `harvest_rewards` under \
                     `owner:Binance` (recipient 0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266) is not \
                     one of [\"transfer_to_address\", \"unwrap_and_transfer_native\", \
                     \"unwrap_and_transfer_native_fixed\", \
                     \"unwrap_and_transfer_native_fixed_cooldown\"] — refused, never neutral"
                );
            }
            other => panic!("{other:?}"),
        }
    }

    /// An ordinary (non-egress) harvest verb: silent stays silent (neutral downstream), and a
    /// disagreement is discarded, as the governors path does for a position verb; never a refusal.
    #[test]
    fn an_ordinary_harvest_verb_is_silent_or_discarded_never_refused() {
        let claim = "merkl.claim.USDC";
        assert_eq!(
            harvest_direction(&[pkg("x/p", &[], &[])], claim),
            HarvestDirection::Silent
        );
        assert_eq!(harvest_direction(&[], claim), HarvestDirection::Silent);
        let p = [
            pkg("a/p", &[("claim", "neutral")], &[]),
            pkg("b/p", &[("claim", "increase")], &[]),
        ];
        assert_eq!(harvest_direction(&p, claim), HarvestDirection::Silent);
        // …and an agreeing declaration on an ordinary verb is honoured.
        let p = [
            pkg("a/p", &[("claim", "neutral")], &[]),
            pkg("b/p", &[("claim", "neutral")], &[]),
        ];
        assert_eq!(
            harvest_direction(&p, claim),
            HarvestDirection::Declared(Direction::Neutral)
        );
    }
}

#[cfg(test)]
mod swapper_remedy_tests {
    use super::*;
    use crate::chain::swappers::{self, KYBER_ROUTER};
    use alloy::{
        primitives::{U256, address},
        providers::{Provider, ProviderBuilder, mock::Asserter},
    };

    fn kyber_quote() -> crate::quotes::Quote {
        crate::quotes::Quote {
            adapter: "kyber",
            input_token: address!("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"),
            output_token: address!("0x4200000000000000000000000000000000000006"),
            input_amount: U256::from(10_000_000u64),
            expected_out: U256::from(1u64),
            min_out: U256::from(1u64),
            data: alloy::primitives::Bytes::from(vec![0xabu8; 4]),
            execution_target: KYBER_ROUTER,
            approval_target: KYBER_ROUTER,
            price_impact_pct: None,
            valid_hint_s: 30,
            slippage_bps: 50,
        }
    }

    fn targets(a: alloy::primitives::Address) -> alloy::primitives::Bytes {
        let mut b = vec![0u8; 64];
        b[12..32].copy_from_slice(a.as_slice());
        b[44..64].copy_from_slice(a.as_slice());
        alloy::primitives::Bytes::from(b)
    }

    /// A module whose swapperId `at` holds the Kyber router and whose other ids are unset, as
    /// `getSwapperTargets` answers it.
    async fn scan_with_kyber_at(at: u16) -> swappers::Scan {
        let a = Asserter::new();
        for id in 0..=swappers::SCAN_MAX_ID {
            if id == at {
                a.push_success(&targets(KYBER_ROUTER));
            } else {
                a.push_success(&alloy::primitives::Bytes::from(vec![0u8; 64]));
            }
        }
        let provider = ProviderBuilder::new().connect_mocked_client(a).erased();
        swappers::scan(
            &provider,
            address!("0x5AFe00000000000000000000000000000000B003"),
            &[],
        )
        .await
    }

    /// The swapper-mapping guard. The router is registered under swapperId 1 and the local mapping
    /// is absent. The remedy must name `kyber = 1`, the id the chain has, and must contain no
    /// registration call in either rendering.
    #[tokio::test]
    async fn a_registered_router_is_remedied_with_a_config_line_and_no_transaction() {
        let s = crate::setup::requirements::tests_support::demo_settings(false);
        let mut cfg = s.machines["demo"].clone();
        cfg.swappers.clear(); // the live shape: no local mapping at all
        let quote = kyber_quote();
        let scan = scan_with_kyber_at(1).await;

        let err = render_swapper_not_configured("mainnet_safe", &cfg, &quote, &scan);
        let (swapper_id, registration, calldata) = match &err {
            Error::SwapperNotConfigured {
                swapper_id,
                registration,
                calldata,
                ..
            } => (*swapper_id, *registration, calldata.clone()),
            other => panic!("wrong error: {other:?}"),
        };
        assert_eq!(
            swapper_id,
            Some(1),
            "the id comes from the chain, not a convention"
        );
        assert_eq!(registration, swappers::REG_FOUND);
        assert_eq!(calldata, None, "nothing to register");

        let text = err.to_string();
        println!("\n─── swapper_not_configured, router already registered ───\n{text}");
        assert!(
            text.contains("[safes.mainnet_safe.swappers]\nkyber = 1"),
            "the remedy must be the exact config line: {text}"
        );
        assert!(
            !text.contains("setSwapperTargets"),
            "a remedy that creates a duplicate registration is worse than none: {text}"
        );

        // The payload an agent actually relays: same constraint, or the two renderings drift.
        let payload = crate::tools::write_tools::map_exec_error_payload(err)
            .data
            .expect("payload present");
        println!(
            "─── payload ───\n{}",
            serde_json::to_string_pretty(&payload).unwrap()
        );
        assert_eq!(payload["code"], "swapper_not_configured");
        assert_eq!(payload["swapper_id"], 1);
        assert_eq!(payload["router_registration"], swappers::REG_FOUND);
        assert_eq!(
            payload["config_snippet"],
            "[safes.mainnet_safe.swappers]\nkyber = 1"
        );
        assert!(
            payload.get("set_targets_calldata").is_none(),
            "no registration calldata may be offered when the router is already registered: {payload}"
        );
        assert!(
            !serde_json::to_string(&payload)
                .unwrap()
                .contains("setSwapperTargets"),
            "{payload}"
        );
    }

    /// Base's Kyber lives at swapperId 0. Same derivation, and the answer is 0: two chains, one
    /// router, two ids, so no convention can be right.
    #[tokio::test]
    async fn the_derived_id_follows_the_chain_not_the_adapter_name() {
        let s = crate::setup::requirements::tests_support::demo_settings(false);
        let mut cfg = s.machines["demo"].clone();
        cfg.swappers.clear();
        let err = render_swapper_not_configured(
            "base_safe",
            &cfg,
            &kyber_quote(),
            &scan_with_kyber_at(0).await,
        );
        assert!(
            err.to_string()
                .contains("[safes.base_safe.swappers]\nkyber = 0"),
            "{err}"
        );
        assert!(!err.to_string().contains("setSwapperTargets"), "{err}");
    }

    /// Registered nowhere: both halves are missing, so the registration call is offered, at a free
    /// id, with the config line too.
    #[tokio::test]
    async fn an_unregistered_router_gets_both_halves() {
        let s = crate::setup::requirements::tests_support::demo_settings(false);
        let cfg = s.machines["demo"].clone(); // kyber = 1 stays mapped
        let a = Asserter::new();
        // Something else at id 1 (what `kyber = 1` points at), rest unset.
        for id in 0..=swappers::SCAN_MAX_ID {
            if id == 1 {
                a.push_success(&targets(address!(
                    "0x00000000000000000000000000000000000000ee"
                )));
            } else {
                a.push_success(&alloy::primitives::Bytes::from(vec![0u8; 64]));
            }
        }
        let provider = ProviderBuilder::new().connect_mocked_client(a).erased();
        let scan = swappers::scan(&provider, cfg.module, &[1]).await;
        let err = render_swapper_not_configured("demo", &cfg, &kyber_quote(), &scan);
        let text = err.to_string();
        println!("\n─── swapper_not_configured, registered nowhere ───\n{text}");
        assert!(text.contains("setSwapperTargets(2"), "{text}");
        assert!(
            text.contains("[safes.demo.swappers]\nkyber = 2"),
            "the free id steps over id 1, which is in use: {text}"
        );
        assert!(matches!(
            err,
            Error::SwapperNotConfigured {
                swapper_id: Some(2),
                registration,
                calldata: Some(_),
                ..
            } if registration == swappers::REG_ABSENT
        ));
    }

    /// A read that failed is not an empty module. The remedy becomes an ordered procedure (look,
    /// then register only if nothing is there), so no duplicate is created on the strength of a
    /// read that did not happen.
    #[tokio::test]
    async fn an_unreadable_module_says_so_and_puts_the_read_first() {
        let s = crate::setup::requirements::tests_support::demo_settings(false);
        let cfg = s.machines["demo"].clone();
        let scan = swappers::all_unreadable("no provider for chain base".into());
        let err = render_swapper_not_configured("demo", &cfg, &kyber_quote(), &scan);
        let text = err.to_string();
        println!("\n─── swapper_not_configured, scan unverified ───\n{text}");
        assert!(text.contains("could NOT read"), "{text}");
        assert!(
            text.find("read getSwapperTargets").unwrap() < text.find("setSwapperTargets").unwrap(),
            "the read must come before the registration: {text}"
        );
        assert!(matches!(
            err,
            Error::SwapperNotConfigured {
                registration,
                swapper_id: None,
                calldata: None,
                ..
            } if registration == swappers::REG_UNKNOWN
        ));
        // Nothing paste-ready: an id and a calldata blob sent against a module that already has the
        // router would create a duplicate.
        let payload = crate::tools::write_tools::map_exec_error_payload(err)
            .data
            .expect("payload present");
        for absent in ["swapper_id", "config_snippet", "set_targets_calldata"] {
            assert!(
                payload.get(absent).is_none(),
                "{absent} must be absent when the scan failed: {payload}"
            );
        }
        assert_eq!(payload["router_registration"], swappers::REG_UNKNOWN);
    }
}

#[cfg(test)]
mod global_denial_merge_tests {
    use super::*;
    use crate::policy::global_eval::Denial;
    use crate::policy::mandate::ReviewMode;

    fn global_deny() -> Denial {
        Denial {
            rule: "global.caps.concentration".into(),
            explanation: "would exceed 20% of global NAV".into(),
            remediation: None,
        }
    }

    /// A G1 global-cap breach must deny an action that the per-action engine only flagged
    /// `NeedsReview`, not leave it queued to auto-execute at the veto deadline.
    #[test]
    fn a_global_denial_denies_a_needs_review_action_not_only_an_allow() {
        // Allow → Deny.
        assert!(matches!(
            apply_global_denial(Verdict::Allow, Some(global_deny())),
            Verdict::Deny { .. }
        ));

        // NeedsReview → Deny (the review threshold is where the largest actions land).
        let needs_review = Verdict::NeedsReview {
            mode: ReviewMode::VetoWindow,
            reason: "above per-tx review threshold".into(),
        };
        match apply_global_denial(needs_review, Some(global_deny())) {
            Verdict::Deny { rule, .. } => assert_eq!(rule, "global.caps.concentration"),
            other => panic!(
                "a global concentration breach on a review-threshold action must DENY, \
                 got {other:?} — it would auto-execute at the veto deadline"
            ),
        }
    }

    /// A per-action deny keeps its own reason: it bound first, and the global rule must not mask
    /// which rule actually stopped the action.
    #[test]
    fn a_per_action_deny_is_not_overwritten_by_a_global_one() {
        let per_action = Verdict::Deny {
            rule: "caps.per_tx".into(),
            explanation: "over per-tx cap".into(),
            remediation: None,
        };
        match apply_global_denial(per_action, Some(global_deny())) {
            Verdict::Deny { rule, .. } => assert_eq!(rule, "caps.per_tx"),
            other => panic!("expected the per-action deny preserved, got {other:?}"),
        }
    }

    /// No global denial: the per-action verdict stands unchanged.
    #[test]
    fn no_global_denial_leaves_the_verdict_alone() {
        assert!(matches!(
            apply_global_denial(Verdict::Allow, None),
            Verdict::Allow
        ));
        assert!(matches!(
            apply_global_denial(
                Verdict::NeedsReview {
                    mode: ReviewMode::ExplicitApproval,
                    reason: "x".into()
                },
                None
            ),
            Verdict::NeedsReview { .. }
        ));
    }
}

/// Test helpers other modules' tests share (the readiness probe's tests need the same governed
/// fixture as the hook's).
#[cfg(test)]
pub(crate) mod test_support {
    use super::PipelineCtx;

    /// Makes `package_id` the sole governor of `position_id` on `machine`: the same `ctx.provenance`
    /// shape `provenance::build` produces, and the authority `manifest_direction` consults.
    pub(crate) fn set_governor(
        ctx: &mut PipelineCtx,
        machine: &str,
        position_id: &str,
        package_id: &str,
    ) {
        let mut prov = crate::packages::provenance::MachineProvenance::default();
        prov.governors.insert(
            position_id.into(),
            vec![crate::packages::provenance::PackageRef {
                package_id: package_id.into(),
                has_feed: false,
                directions: Default::default(),
                egress: vec![],
            }],
        );
        let mut map = crate::packages::provenance::ProvenanceMap::new();
        map.insert(machine.into(), prov);
        ctx.provenance = std::sync::Arc::new(std::sync::RwLock::new(map));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn swap_fee_note_says_subscription_and_stays_quiet_at_zero() {
        let on = swap_fee_note(Some(0.3), true).unwrap();
        assert!(on.contains("0.3% fee on top of the swap-loss limit"));
        assert!(on.contains("subscription lowers it"));
        assert_eq!(swap_fee_note(Some(0.0), true), None);
        assert_eq!(swap_fee_note(Some(0.0), false), None);
        let bad = swap_fee_note(None, true).unwrap();
        assert!(bad.contains("could not be read"));
        assert!(!bad.contains("0%"));
        assert!(bad.contains("subscription"));
    }

    /// A fee above zero on a wallet whose fee follows the plan says the shown fee is the current
    /// one and that the plan's fee applies shortly; it names no number of its own.
    #[test]
    fn a_fee_above_zero_on_a_provider_module_says_the_plans_fee_applies_shortly() {
        let s = swap_fee_note(Some(0.05), true).unwrap();
        assert!(s.starts_with("Each swap through this wallet pays a 0.05% fee"));
        assert!(s.contains("subscription lowers it"));
        assert!(s.ends_with(SWAP_FEE_FOLLOWS_PLAN), "{s}");
        assert!(SWAP_FEE_FOLLOWS_PLAN.contains("your plan's fee applies shortly"));
        assert!(
            SWAP_FEE_FOLLOWS_PLAN.contains("the preview always shows the fee the next swap pays")
        );
        assert!(!SWAP_FEE_FOLLOWS_PLAN.chars().any(|c| c.is_ascii_digit()));
        // Not said where the fee doesn't follow a plan, at a zero fee, or when the fee is unread.
        assert!(
            !swap_fee_note(Some(0.05), false)
                .unwrap()
                .contains("applies shortly")
        );
        assert_eq!(swap_fee_note(Some(0.0), true), None);
        assert!(
            !swap_fee_note(None, true)
                .unwrap()
                .contains("applies shortly")
        );
    }

    #[test]
    fn every_orbit_provider_fee_sentence_carries_the_subscription_clause() {
        for n in [Some(0.3), Some(1.0), None] {
            let s = swap_fee_note(n, true).unwrap();
            assert!(s.to_lowercase().contains("fee") && s.contains("subscription"));
        }
    }

    #[test]
    fn a_non_orbit_or_unreadable_provider_gets_no_subscription_clause() {
        let s = swap_fee_note(Some(0.3), false).unwrap();
        assert!(s.contains("0.3% fee on top of the swap-loss limit"));
        assert!(!s.contains("subscription"));
        assert!(!swap_fee_note(None, false).unwrap().contains("subscription"));
    }

    use super::*;

    fn probe_row(status: &str, updated: i64, detail: &str) -> crate::indexer::store::OperationRow {
        crate::indexer::store::OperationRow {
            id: "k".into(),
            machine: "demo".into(),
            kind: "execute".into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: None,
            detail_json: detail.into(),
            created_unix: 1,
            updated_unix: updated,
        }
    }

    /// A retry under a key whose earlier attempt failed before sending releases its own hold when
    /// it also fails before sending, whatever the older row says.
    #[test]
    fn a_failed_retry_under_the_same_key_releases_its_own_hold() {
        let earlier = probe_row("precondition_missing", 10, r#"{"call":{}}"#);
        assert!(
            !probe_written(Some(&earlier), Some(&earlier)),
            "untouched row: this attempt never reached the probe"
        );
        assert!(!probe_written(None, None));
        let probe = r#"{"broadcast_probe":{"from":"0x1111111111111111111111111111111111111111","chain":"base","nonce":3,"target":"mainnet"}}"#;
        let written = probe_row("send_unconfirmed", 20, probe);
        assert!(probe_written(Some(&earlier), Some(&written)));
        assert!(probe_written(None, Some(&written)));
        let old_probe = probe_row("never_broadcast", 5, probe);
        assert!(
            !probe_written(Some(&old_probe), Some(&old_probe)),
            "an older attempt's probe is not this attempt's"
        );
    }

    /// A receipt already past its window when execute is called is refused typed; a fresh or
    /// unknown one is left to the later checks.
    #[test]
    fn a_receipt_expired_on_arrival_is_refused_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let id = format!("sim_{}", "ab".repeat(32));
        crate::writes::receipt_window::stamp(&id, 1_000);
        let err = expired_on_arrival(dir.path(), &id, 1_050).unwrap_err();
        assert!(
            matches!(
                err,
                Error::SimulationExpired {
                    age_s: 50,
                    window_s: 40
                }
            ),
            "{err:?}"
        );
        let payload = crate::tools::write_tools::map_exec_error_payload(err);
        let data = payload.data.unwrap();
        assert_eq!(data["code"], "simulation_stale");
        assert_eq!(data["age_s"], 50);
        assert_eq!(data["valid_for_s"], 40);
        assert!(expired_on_arrival(dir.path(), &id, 1_040).is_ok());
        assert!(expired_on_arrival(dir.path(), "sim_unknown", 1_050).is_ok());
    }

    /// A new simulation comes only with the receipt of exactly this call from exactly this wallet,
    /// and asking doesn't use the receipt up.
    #[tokio::test]
    async fn an_expired_simulation_is_known_by_its_exact_call() {
        use crate::writes::RunOn;
        let dir = tempfile::tempdir().unwrap();
        let ctx = receipt_gate_ctx(dir.path()).await;
        let from = Address::repeat_byte(5);
        let call = raw_call("0xdeadbeef");
        let (cfg, lib) = (ctx.cfg("demo").unwrap(), ctx.lib("demo").unwrap());
        let built = build_governed_call(&ctx, "demo", cfg, lib, &call, None).unwrap();
        let key = crate::writes::build::call_key(&cfg.chain, "demo", from, &built);
        let id = ctx.receipts.issue(key, 1).id;
        let ask = |call: CallSpec, id: String, from: Address| {
            let ctx = ctx.clone();
            async move { expired_call(&ctx, "demo", &call, &id, from, RunOn::Live).await }
        };
        assert_eq!(ask(call.clone(), id.clone(), from).await, ExpiredCall::Same);
        assert_eq!(
            ask(raw_call("0xdeadbeee"), id.clone(), from).await,
            ExpiredCall::Other
        );
        assert_eq!(
            ask(call.clone(), id.clone(), Address::repeat_byte(6)).await,
            ExpiredCall::Other
        );
        assert_eq!(
            ask(call, "sim_unknown".into(), from).await,
            ExpiredCall::Other
        );
        assert!(ctx.receipts.peek(&id, key).is_ok());
    }

    /// A swap whose quote has run out asks for a new quote and fetches none by itself.
    #[tokio::test]
    async fn an_expired_swap_asks_for_a_new_quote() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = receipt_gate_ctx(dir.path()).await;
        ctx.quotes = Arc::new(crate::quotes::QuoteStore::new(0));
        let quote = crate::quotes::Quote {
            adapter: "fake",
            input_token: Address::repeat_byte(0xa1),
            output_token: Address::repeat_byte(0xb2),
            input_amount: U256::from(100u64),
            expected_out: U256::from(1_000u64),
            min_out: U256::from(995u64),
            data: Default::default(),
            execution_target: Address::repeat_byte(0x77),
            approval_target: Address::repeat_byte(0x77),
            price_impact_pct: None,
            valid_hint_s: 30,
            slippage_bps: 50,
        };
        let id = ctx.quotes.put("demo", quote);
        let call = CallSpec::Swap {
            quote_id: Some(id),
            order: None,
        };
        let from = Address::repeat_byte(5);
        assert_eq!(
            expired_call(
                &ctx,
                "demo",
                &call,
                "sim_x",
                from,
                crate::writes::RunOn::Live
            )
            .await,
            ExpiredCall::NewQuote
        );
    }

    /// Only a receipt for this exact call that outlived its window is replaced by the fresh facts simulation.
    #[test]
    fn a_stale_receipt_for_a_different_call_is_never_substituted() {
        let expired: crate::Result<()> = Err(Error::SimulationExpired {
            age_s: 50,
            window_s: 40,
        });
        assert!(substitute_stale_receipt(&expired, true));
        assert!(!substitute_stale_receipt(&expired, false));
        assert!(!substitute_stale_receipt(
            &Err(Error::SimulationRequired),
            true
        ));
        assert!(!substitute_stale_receipt(&Ok(()), true));
    }

    #[cfg(feature = "write")]
    mod subscription_send_gate {
        use super::*;
        use alloy::primitives::{Bytes, FixedBytes, U128, U256};
        use alloy::signers::local::PrivateKeySigner;
        use alloy::sol_types::SolCall;

        async fn fixture(
            dir: &std::path::Path,
            amount: u64,
        ) -> (PipelineCtx, InstructionLibrary, BuiltCall) {
            let service = crate::tools::tests::offline_service(dir).await;
            let mut ctx = service.pipeline();
            let signer =
                PrivateKeySigner::from_bytes(&alloy::primitives::B256::repeat_byte(7)).unwrap();
            ctx.operator = Some(signer.address());
            ctx.wallet = Some(EthereumWallet::from(signer));
            ctx.settings.machines.get_mut("demo").unwrap().chain = "base".into();
            let mut command = [0u8; 32];
            command[..4]
                .copy_from_slice(&alloy::primitives::keccak256("approve(address,uint256)")[..4]);
            command[4..12].copy_from_slice(&[1, 0, 1, 255, 0, 0, 0, 255]);
            command[12..].copy_from_slice(crate::onboard::subscribe::USDC.as_slice());
            let mut receiver = [0u8; 32];
            receiver[12..].fill(3);
            let root = transpiler::types::Rootfile::from(vec![
                transpiler::types::NamedMakinaInstruction {
                    protocol_name: "approve".into(),
                    instruction_name: "approve_spender".into(),
                    token_name: "basic".into(),
                    inner: transpiler::types::MakinaInstruction {
                        position_id: U256::from(1001),
                        description: None,
                        tags: vec![],
                        is_debt: false,
                        group_id: U256::ZERO,
                        instruction_type: transpiler::types::InstructionType::Management,
                        affected_tokens: vec![],
                        position_tokens: vec![],
                        commands: vec![FixedBytes::from(command)],
                        state: vec![
                            Bytes::copy_from_slice(&receiver),
                            Bytes::copy_from_slice(&U256::from(amount).to_be_bytes::<32>()),
                        ],
                        bitmap: U128::from(3u128 << 126),
                        inputs_slots: vec![],
                    },
                },
            ]);
            let path = dir.join("subscription-root.toml");
            std::fs::write(&path, toml::to_string(&root).unwrap()).unwrap();
            let lib = InstructionLibrary::load(&crate::settings::RootfileSource::Local(path))
                .await
                .unwrap();
            let built = crate::writes::build::build_call(
                ctx.cfg("demo").unwrap(),
                &lib,
                &CallSpec::ManagePosition {
                    mgmt_action: "approve.approve_spender.basic".into(),
                    mgmt_params: Default::default(),
                    acct_action: None,
                    acct_params: Default::default(),
                },
            )
            .unwrap();
            let mut provenance = crate::packages::provenance::MachineProvenance::default();
            provenance.governors.insert(
                "1001".into(),
                vec![crate::packages::provenance::PackageRef {
                    package_id: crate::onboard::corridor::BASIC_OPS.into(),
                    has_feed: false,
                    directions: Default::default(),
                    egress: vec![],
                }],
            );
            ctx.provenance
                .write()
                .unwrap()
                .insert("demo".into(), provenance);
            (ctx, lib, built)
        }

        fn core(key: &str) -> ExecuteArgsCore {
            ExecuteArgsCore {
                sim_receipt: "none".into(),
                idempotency_key: key.into(),
                initiator: "agent".into(),
                target: ExecTarget::Mainnet,
            }
        }

        #[tokio::test]
        async fn subscription_continuation_policy_preserves_operation_id_and_send_gate_rejects_other_call()
         {
            let dir = tempfile::Builder::new()
                .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
                .unwrap();
            let (service, id, built) =
                crate::tools::subscription_checkout_tools::tests::requested_fixture(dir.path())
                    .await;
            let mut ctx = service.pipeline();
            let signer = PrivateKeySigner::random();
            ctx.wallet = Some(EthereumWallet::from(signer));
            let cfg = ctx.cfg("demo").unwrap();
            assert_eq!(
                pending_review_id(
                    &ctx,
                    "demo",
                    cfg,
                    &built,
                    &core(&id),
                    "pc_new_random".into()
                )
                .unwrap(),
                id
            );
            let mut wrong = built.clone();
            wrong.data = Bytes::from_static(&[1, 2, 3, 4]);
            assert!(
                pending_review_id(&ctx, "demo", cfg, &wrong, &core(&id), "pc_other".into())
                    .is_err()
            );
            let failure = run_execute(
                &ctx,
                "demo",
                cfg,
                &ctx.libraries["demo"],
                &wrong,
                &core(&id),
                None,
                "walled",
                None,
                None,
                false,
            )
            .await
            .unwrap_err();
            assert!(failure.to_string().contains("subscription"), "{failure}");
            assert!(
                ctx.indexer
                    .lock()
                    .unwrap()
                    .get_operation(&id)
                    .unwrap()
                    .is_none()
            );
        }

        #[tokio::test]
        async fn actual_send_gate_ignores_missing_corrupt_or_misleading_display_summary() {
            let dir = tempfile::tempdir().unwrap();
            let (ctx, lib, mut built) = fixture(dir.path(), 2000).await;
            for (i, summary) in ["{}", "{", r#"{"kind":"harvest","action":"erc20.transfer"}"#]
                .into_iter()
                .enumerate()
            {
                built.summary_json = summary.into();
                built.label = "gas top-up";
                let error = run_execute(
                    &ctx,
                    "demo",
                    ctx.cfg("demo").unwrap(),
                    &lib,
                    &built,
                    &core(&i.to_string()),
                    None,
                    "walled",
                    None,
                    None,
                    false,
                )
                .await
                .unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains("Subscription approval not confirmed"),
                    "{error}"
                );
            }
            let mut call =
                crate::chain::module::IMakinaXModule::managePositionCall::abi_decode(&built.data)
                    .unwrap();
            call.mgmt.state[1] = Bytes::copy_from_slice(&U256::MAX.to_be_bytes::<32>());
            built.data = call.abi_encode().into();
            let error = run_execute(
                &ctx,
                "demo",
                ctx.cfg("demo").unwrap(),
                &lib,
                &built,
                &core("mutated"),
                None,
                "walled",
                None,
                None,
                false,
            )
            .await
            .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("does not match an exact signed management action"),
                "{error}"
            );
        }

        #[tokio::test]
        async fn revoke_and_unrelated_provenance_do_not_gain_a_subscription_gate() {
            let dir = tempfile::tempdir().unwrap();
            let (ctx, lib, built) = fixture(dir.path(), 0).await;
            let error = run_execute(
                &ctx,
                "demo",
                ctx.cfg("demo").unwrap(),
                &lib,
                &built,
                &core("revoke"),
                None,
                "walled",
                None,
                None,
                false,
            )
            .await
            .unwrap_err();
            assert!(!error.to_string().contains("Subscription"), "{error}");
            let dir2 = tempfile::tempdir().unwrap();
            let (ctx, lib, built) = fixture(dir2.path(), 2000).await;
            ctx.provenance
                .write()
                .unwrap()
                .get_mut("demo")
                .unwrap()
                .governors
                .get_mut("1001")
                .unwrap()[0]
                .package_id = "example/other-ops".into();
            let error = run_execute(
                &ctx,
                "demo",
                ctx.cfg("demo").unwrap(),
                &lib,
                &built,
                &core("other"),
                None,
                "walled",
                None,
                None,
                false,
            )
            .await
            .unwrap_err();
            assert!(!error.to_string().contains("Subscription"), "{error}");
        }

        /// Simulate's readiness reads exactly execute's consent rule: a lapsed price quote is "not
        /// ready" with its plain reason, a confirmed one stays ready, and a call that is not a
        /// subscription approval is untouched.
        #[tokio::test]
        async fn simulate_readiness_follows_the_price_quote_execute_would_check() {
            use crate::writes::execute::ExecuteBlocker as B;
            let dir = tempfile::tempdir().unwrap();
            let (ctx, lib, built) = fixture(dir.path(), 2000).await;
            let cfg = ctx.cfg("demo").unwrap();
            let state = ctx.settings.state_dir();
            assert!(state.starts_with(dir.path()), "the test owns its state");
            let call = CallSpec::ManagePosition {
                mgmt_action: "approve.approve_spender.basic".into(),
                mgmt_params: Default::default(),
                acct_action: None,
                acct_params: Default::default(),
            };
            let blocker = |t| execute_blocker(&ctx, "demo", cfg, &lib, &built, &call, t, false);
            // No confirmed quote yet.
            assert_eq!(blocker(ExecTarget::Dev), Some(B::SubscriptionNotConfirmed));
            let payer = crate::onboard::subscription_consent::Payer {
                safe: "demo".into(),
                chain: "base".into(),
                chain_id: 8453,
                safe_address: cfg.safe,
                module_address: cfg.module,
            };
            let spender = alloy::primitives::Address::repeat_byte(3);
            let now = chrono::Utc::now().timestamp();
            let confirm = |issued: i64| {
                let q = crate::onboard::subscription_consent::test_quote(
                    payer.clone(),
                    spender,
                    "2000",
                    issued,
                );
                let staged =
                    crate::onboard::subscription_consent::stage_locked(&state, q.clone(), issued)
                        .unwrap();
                crate::onboard::subscription_consent::confirm_locked(
                    &state,
                    &staged.quote.reference(),
                    &q,
                    issued + 1,
                )
                .unwrap();
            };
            // A quote whose window already ran out.
            confirm(now - crate::onboard::subscription_consent::QUOTE_TTL - 60);
            assert_eq!(blocker(ExecTarget::Dev), Some(B::SubscriptionQuoteExpired));
            let (ready, next) = readiness(
                true,
                Some(&serde_json::json!({"verdict":"allow"})),
                blocker(ExecTarget::Dev),
            );
            assert!(!ready);
            assert!(next.contains("expired"), "{next}");
            for banned in [
                "quote_digest",
                "expires_at",
                "approval_reference",
                "authorize",
            ] {
                assert!(!next.contains(banned), "{next}");
            }
            // A fresh, confirmed quote: the same rule says ready.
            confirm(now - 5);
            assert_eq!(blocker(ExecTarget::Dev), None);
            // A call that is not a subscription approval is never blocked by it.
            let plain = CallSpec::Raw {
                to: format!("{:?}", cfg.module),
                data: "0xdeadbeef".into(),
                value: None,
            };
            let plain_built = crate::writes::build::build_call(cfg, &lib, &plain).unwrap();
            std::fs::remove_dir_all(state.join("subscription-consent")).unwrap();
            assert_eq!(
                execute_blocker(
                    &ctx,
                    "demo",
                    cfg,
                    &lib,
                    &plain_built,
                    &plain,
                    ExecTarget::Dev,
                    false
                ),
                None
            );
        }

        #[tokio::test]
        async fn duplicate_execution_recovery_precedes_consent_and_never_sends_again() {
            let dir = tempfile::tempdir().unwrap();
            let (ctx, lib, built) = fixture(dir.path(), 2000).await;
            let result = ExecutionResult {
                timings: None,
                idempotency_key: "done".into(),
                duplicate: false,
                status: "success".into(),
                tx_hash: Some("0xabc".into()),
                gas_used: Some(1),
                block: Some(2),
                decoded_events: vec![],
                error: None,
                notes: None,
                gas: None,
                core_order: None,
                core_transfer: None,
            };
            ctx.indexer
                .lock()
                .unwrap()
                .insert_execution(&crate::indexer::ExecutionRow {
                    idempotency_key: "done".into(),
                    machine: "demo".into(),
                    initiator: "agent".into(),
                    sim_receipt_id: "original".into(),
                    tx_hash: result.tx_hash.clone(),
                    status: "success".into(),
                    gas_used: Some(1),
                    block: Some(2),
                    decoded_events_json: "[]".into(),
                    result_json: serde_json::to_string(&result).unwrap(),
                    ts_unix: 100,
                    policy_json: None,
                })
                .unwrap();
            let recovered = run_execute(
                &ctx,
                "demo",
                ctx.cfg("demo").unwrap(),
                &lib,
                &built,
                &core("done"),
                None,
                "walled",
                None,
                None,
                false,
            )
            .await
            .unwrap();
            assert!(recovered.duplicate);
            assert_eq!(recovered.tx_hash, result.tx_hash);
            ctx.indexer
                .lock()
                .unwrap()
                .record_operation(&crate::indexer::store::OperationRow {
                    id: "unknown".into(),
                    machine: "demo".into(),
                    kind: "manage_position".into(),
                    status: crate::reliability::status::SEND_UNCONFIRMED.into(),
                    reason_code: None,
                    reason: None,
                    remediation: None,
                    tx_hash: None,
                    detail_json: "{}".into(),
                    created_unix: 1,
                    updated_unix: 1,
                })
                .unwrap();
            let error = run_execute(
                &ctx,
                "demo",
                ctx.cfg("demo").unwrap(),
                &lib,
                &built,
                &core("unknown"),
                None,
                "walled",
                None,
                None,
                false,
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains("UNRESOLVED"), "{error}");
            assert!(!error.to_string().contains("Subscription"), "{error}");
        }
    }

    /// Simulate and execute answer "is this authorized?" from the same resolution, on both schemas.
    /// The per-chain expression is kept as a negative control: it must stay `None` under G1, so the
    /// mainnet gate never consumes it.
    mod cc112_one_authorization {
        use crate::policy::MandateRegistry;
        use crate::settings::Settings;

        fn settings(dir: &std::path::Path) -> Settings {
            let toml_s = format!(
                r#"
[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/x.toml"
mandate_path = "{}"
"#,
                dir.join("demo.toml").display()
            );
            toml::from_str(&toml_s).unwrap()
        }

        fn g1_doc() -> crate::policy::global::GlobalMandate {
            crate::policy::global::parse_global(
                r#"
[mandate]
schema = "g1"
version = 1
safes = ["demo"]

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "100"
daily_deployment = "500"

[global.review]
mode = "explicit_approval"
above_per_tx = "50"
above_daily = "200"
"#,
            )
            .unwrap()
        }

        const PER_CHAIN: &str = r#"
[mandate]
version = 1
machine = "demo"

[caps]
per_tx = "500"
daily_deployment = "2000"

[cadence]
max_actions_per_hour = 4
max_actions_per_day = 12

[review]
mode = "explicit_approval"
above_per_tx = "250"
above_daily = "1000"
"#;

        #[test]
        fn g1_only_fleet_authorizes_mainnet_and_the_old_gate_input_shows_why_it_could_not() {
            let dir = tempfile::tempdir().unwrap();
            let cfg = settings(dir.path());
            let reg = MandateRegistry::with_global_path(&cfg, dir.path().join("g/global.toml"));
            reg.activate_global(&g1_doc()).unwrap();
            assert!(matches!(
                reg.schema_state(),
                crate::policy::g1_runtime::SchemaState::Global
            ));

            // The resolution: what simulate reports from and what the mainnet gate consumes.
            let governing = crate::pipeline::governing_mandate_from(&reg, &cfg, "demo", "OPEN");
            assert!(governing.is_some(), "a G1-only fleet is governed");

            // Execute-side: the gate passes with a G1 mandate…
            crate::writes::execute::authorize_mainnet(true, governing.is_some(), false, "demo")
                .expect("mainnet must authorize on a governed G1 fleet");
            // …and still refuses on each of the other conditions.
            assert!(crate::writes::execute::authorize_mainnet(false, true, false, "demo").is_err());
            assert!(crate::writes::execute::authorize_mainnet(true, true, true, "demo").is_err());

            // Negative control: under G1 the per-chain slot is empty. If this ever turns Some, the schema
            // model changed and this test needs re-deriving.
            let old_gate_input = reg.active_per_chain("demo", "OPEN").is_some();
            assert!(
                !old_gate_input,
                "the per-chain slot must stay empty under G1"
            );
            let old =
                crate::writes::execute::authorize_mainnet(true, old_gate_input, false, "demo");
            assert!(
                matches!(old, Err(crate::Error::MainnetMandateRequired(_))),
                "the pre-fix computation refuses a governed fleet — the cold-run defect: {old:?}"
            );
        }

        #[test]
        fn per_chain_fleet_behaviour_is_unchanged_and_the_paths_agree() {
            let dir = tempfile::tempdir().unwrap();
            let cfg = settings(dir.path());
            std::fs::write(dir.path().join("demo.toml"), PER_CHAIN).unwrap();
            let reg = MandateRegistry::with_global_path(&cfg, dir.path().join("g/global.toml"));
            assert!(matches!(
                reg.schema_state(),
                crate::policy::g1_runtime::SchemaState::PerChain
            ));

            let governing = crate::pipeline::governing_mandate_from(&reg, &cfg, "demo", "OPEN");
            assert!(governing.is_some(), "the per-chain fleet is governed");
            // On the per-chain schema the one resolution is the per-chain lookup: the same mandate.
            assert_eq!(
                governing.as_ref().map(|(m, _)| m.mandate.version),
                reg.active_per_chain("demo", "OPEN")
                    .map(|m| m.mandate.version),
                "per-chain behaviour must be unchanged"
            );
            crate::writes::execute::authorize_mainnet(true, governing.is_some(), false, "demo")
                .expect("per-chain fleet authorizes as before");

            // And with nothing active, both paths refuse together.
            let empty_dir = tempfile::tempdir().unwrap();
            let empty_settings = settings(empty_dir.path());
            let empty = MandateRegistry::with_global_path(
                &empty_settings,
                empty_dir.path().join("g/global.toml"),
            );
            let none =
                crate::pipeline::governing_mandate_from(&empty, &empty_settings, "demo", "OPEN");
            assert!(none.is_none());
            assert!(
                crate::writes::execute::authorize_mainnet(true, none.is_some(), false, "demo")
                    .is_err()
            );
        }
    }

    /// Rails the numbers already imply are surfaced proactively: a phantom charge left remaining
    /// daily (11.51) below review.above_per_tx (12.00), so the review rail is unreachable.
    #[test]
    fn derived_state_surfaces_unreachable_rails() {
        let toml_s = r#"
[mandate]
version = 1
machine = "demo"

[caps]
per_tx = "15"
daily_deployment = "35"

[cadence]
max_actions_per_hour = 2
max_actions_per_day = 12

[review]
mode = "explicit_approval"
above_per_tx = "12"
above_daily = "30"
"#;
        let m: crate::policy::Mandate = toml::from_str(toml_s).unwrap();
        // remaining 11.51 (6dp), review threshold 12.00 → rail unreachable.
        let remaining = U256::from(11_510_000u64);
        let d = derive_policy_state(
            &m,
            Some(remaining),
            Some(6),
            Some(1_000),
            Some(2),
            Some(3),
            Some(100),
            2_000,
        );
        let warnings: Vec<String> = d["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w.as_str().unwrap().to_string())
            .collect();
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("review rail unreachable")
                    && w.contains("11.51")
                    && w.contains("12")),
            "{warnings:?}"
        );
        assert!(
            warnings.iter().any(|w| w.contains("per-tx cap clamped")),
            "{warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("hourly cadence exhausted (2/2)")),
            "{warnings:?}"
        );
        assert_eq!(d["budget_reset_unix"], 1_000 + 86_400);

        // Two-step headroom: remaining covers one max-size leg (15) but not a swap+redeposit pair
        // (2×15=30) → warned; remaining ≥ 2×per_tx → silent.
        let d27 = derive_policy_state(
            &m,
            Some(U256::from(20_000_000u64)),
            Some(6),
            None,
            Some(0),
            Some(0),
            None,
            2_000,
        );
        assert!(
            d27["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("two-step headroom")),
            "1.33× per_tx must warn about the DCA pair: {d27}"
        );
        let d27 = derive_policy_state(
            &m,
            Some(U256::from(31_000_000u64)),
            Some(6),
            None,
            Some(0),
            Some(0),
            None,
            2_000,
        );
        assert!(
            !d27["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("two-step")),
            "≥2× per_tx must stay silent: {d27}"
        );
        assert_eq!(d["cadence"]["day_used"], 3);
        assert_eq!(d["staleness_transition"]["next_tier"], "L1");
        assert_eq!(
            d["staleness_transition"]["effect"],
            crate::policy::l1_staleness_effect(),
            "L1 is a deny of increases, not a confirmation gate"
        );

        // Past L1, still before L2: the next step is L2, and Hold vs ExitOnly
        // must not appear as different effects.
        let d_l2 = derive_policy_state(
            &m,
            Some(U256::from(35_000_000u64)),
            Some(6),
            None,
            Some(0),
            Some(0),
            Some(m.staleness.l1_after_s),
            2_000,
        );
        assert_eq!(d_l2["staleness_transition"]["next_tier"], "L2");
        assert_eq!(
            d_l2["staleness_transition"]["effect"],
            crate::policy::l2_staleness_effect()
        );
        let mut hold = m.clone();
        hold.staleness.l2_policy = crate::policy::mandate::L2Policy::Hold;
        let mut exit_only = m.clone();
        exit_only.staleness.l2_policy = crate::policy::mandate::L2Policy::ExitOnly;
        let age_l2 = Some(m.staleness.l1_after_s);
        let a = derive_policy_state(
            &hold,
            Some(U256::from(35_000_000u64)),
            Some(6),
            None,
            Some(0),
            Some(0),
            age_l2,
            2_000,
        );
        let b = derive_policy_state(
            &exit_only,
            Some(U256::from(35_000_000u64)),
            Some(6),
            None,
            Some(0),
            Some(0),
            age_l2,
            2_000,
        );
        assert_eq!(
            a["staleness_transition"]["effect"],
            b["staleness_transition"]["effect"]
        );

        // Healthy numbers → no warnings.
        let d = derive_policy_state(
            &m,
            Some(U256::from(35_000_000u64)),
            Some(6),
            None,
            Some(0),
            Some(0),
            Some(0),
            2_000,
        );
        assert!(d["warnings"].as_array().unwrap().is_empty(), "{d}");
    }

    /// A failed sim's policy block is verdict sim_failed with the decoded on-chain error and no
    /// policy language (no classification, no caps talk, no "unpriceable").
    #[test]
    fn sim_failed_block_carries_no_policy_language() {
        let decoded = crate::writes::DecodedError {
            code: "vault_paused".into(),
            selector: "0xdeadbeef".into(),
            explanation: "the vault rejected the redeem".into(),
            remediation: Some("try emergency_redeem".into()),
            raw: "0x".into(),
            known: true,
            details: None,
        };
        let block = sim_failed_policy_block(Some(&decoded));
        assert_eq!(block["verdict"], "sim_failed");
        assert_eq!(block["onchain_error"]["code"], "vault_paused");
        assert_eq!(block["remediation"], "try emergency_redeem");
        let text = block.to_string();
        for policy_word in [
            "unpriceable",
            "classification",
            "cap",
            "concentration",
            "cadence",
        ] {
            assert!(
                !text.contains(policy_word),
                "sim_failed block leaked policy language `{policy_word}`: {text}"
            );
        }

        // And the typed execute-path error mirrors the decoded failure.
        let err = sim_failed_error(Some(&decoded));
        let msg = err.to_string();
        assert!(
            msg.contains("vault_paused") && msg.contains("no policy evaluation"),
            "{msg}"
        );
    }

    /// The bridge settlement caveat is a pure constant, unit-tested directly: a full
    /// `simulate_with_policy` round trip needs a live provider, so the attach points themselves are
    /// pinned by the fork e2e.
    #[test]
    fn bridge_settlement_note_flags_unconfirmed_destination() {
        let settings = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let note = bridge_settlement_note(&settings, &bridge_call("mainnet", 1));
        assert_eq!(note["status"], "not_confirmed_by_sim");
        let text = note["note"].as_str().unwrap();
        assert!(text.contains("SOURCE send"), "{text}");
        assert!(text.contains("destination"), "{text}");
        // The caveat names the watcher: this config has no `[bridges.across_v4]` table, so the shipped
        // constant answers.
        let tracked = note["tracked_by"].as_str().expect("a named tracker");
        assert!(
            tracked
                .to_ascii_lowercase()
                .contains(&"0x5c7BCd6E7De5423a257D81B442095A1a6ced35C5".to_ascii_lowercase())
                && tracked.contains("mainnet"),
            "the settlement note must say WHICH contract will confirm arrival, or \
             \"tracked separately\" is exactly the unbacked reassurance this guard forbids: {tracked}"
        );
    }

    /// An empty ledger for `governed_chain_nav` tests.
    pub(crate) fn test_nav_store() -> std::sync::Mutex<crate::indexer::IndexerStore> {
        std::sync::Mutex::new(
            crate::indexer::IndexerStore::open(std::path::Path::new(":memory:"))
                .expect("in-memory ledger"),
        )
    }

    fn demo_settings_with_toml(extra: &str) -> Settings {
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
mainnet = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
guardian_address = "0x28C6c06298d514Db089934071355E5743bf21d60"
[safes.demo.swappers]
kyber = 1
{extra}
"#,
            root = env!("CARGO_MANIFEST_DIR"),
        );
        ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap()
    }

    fn chain_doc(
        machine: &str,
        chain: &str,
        nav: &str,
        in_flight: Vec<crate::portfolio::InFlightBridge>,
    ) -> crate::portfolio::PortfolioDoc {
        crate::portfolio::PortfolioDoc {
            machine: machine.into(),
            chain: chain.into(),
            as_of: "2026-10-10T00:00:00Z".into(),
            block: 1,
            data_age_seconds: 1,
            nav: crate::portfolio::Nav {
                amount: nav.into(),
                currency: "USDC".into(),
                decimals: Some(6),
            },
            idle_balances: vec![],
            positions: vec![],
            guardrails: crate::portfolio::Guardrails {
                operating_mode: "OPEN".into(),
                paused: false,
                suspended: false,
                max_swap_loss_bps: 0,
                max_pos_increase_loss_bps: 0,
                max_pos_decrease_loss_bps: 0,
                instr_cooldown_s: None,
                root: String::new(),
                root_matches_local_rootfile: crate::portfolio::RootMatch::Known(true),
            },
            policy: None,
            bridges_in_flight: in_flight,
            exposure_groups: vec![],
            history: None,
            warnings: vec![],
        }
    }

    fn inbound(value: Option<&str>) -> crate::portfolio::InFlightBridge {
        crate::portfolio::InFlightBridge {
            valuation_complete: Some(value.is_some()),
            op_id: "op-in".into(),
            bridge: "cctp_v2".into(),
            dest_chain: "mainnet".into(),
            dest_chain_id: 1,
            token: "0x4200000000000000000000000000000000000006".into(),
            amount_raw: "30000000".into(),
            state: "sent".into(),
            sent_unix: 1,
            tracking_gap: None,
            arrived: false,
            counted_there: None,
            value_raw: value.map(|v| serde_json::from_value(serde_json::json!(v)).unwrap()),
        }
    }

    /// In-transit value counts on the destination chain from the moment it is sent, so a bridge
    /// into a near-cap chain cannot dodge its allocation.
    #[test]
    fn inbound_transfers_count_toward_the_destination_chain() {
        let s = demo_settings_with_toml(
            r#"
[safes.demo2]
chain = "mainnet"
safe = "0x2222222222222222222222222222222222222222"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#
            .replace("{root}", env!("CARGO_MANIFEST_DIR"))
            .as_str(),
        );
        let safes = vec!["demo".to_string(), "demo2".to_string()];
        let docs = vec![
            chain_doc("demo", "base", "100", vec![inbound(Some("30000000"))]),
            chain_doc("demo2", "mainnet", "50", vec![]),
        ];
        let got = governed_chain_nav(
            &docs,
            &s,
            &safes,
            "mainnet",
            &crate::pipeline::tests::test_nav_store(),
        )
        .unwrap();
        assert_eq!(
            got,
            crate::portfolio::Signed::parse_humanized(
                "80",
                crate::portfolio::exposure::GLOBAL_SCALE
            )
            .unwrap()
        );
        let unpriced = vec![
            chain_doc("demo", "base", "100", vec![inbound(None)]),
            chain_doc("demo2", "mainnet", "50", vec![]),
        ];
        assert!(
            governed_chain_nav(
                &unpriced,
                &s,
                &safes,
                "mainnet",
                &crate::pipeline::tests::test_nav_store()
            )
            .is_none(),
            "an unvalued inbound transfer is never a smaller allocation"
        );
        // The sending chain's own figure is unchanged (its NAV already carries it).
        let base = governed_chain_nav(
            &docs,
            &s,
            &safes,
            "base",
            &crate::pipeline::tests::test_nav_store(),
        )
        .unwrap();
        assert_eq!(
            base,
            crate::portfolio::Signed::parse_humanized(
                "100",
                crate::portfolio::exposure::GLOBAL_SCALE
            )
            .unwrap()
        );
    }

    /// An inbound transfer valued at zero although it carries an amount (no send proof yet, or sent
    /// after the source's snapshot) is unknown for the destination's allocation, never zero; and a
    /// governed Safe with no reading hides its transfers, so the allocation is unknown too.
    #[test]
    fn an_unknown_inbound_or_a_missing_sender_is_never_a_smaller_allocation() {
        let s = demo_settings_with_toml(
            r#"
[safes.demo2]
chain = "mainnet"
safe = "0x2222222222222222222222222222222222222222"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#
            .replace("{root}", env!("CARGO_MANIFEST_DIR"))
            .as_str(),
        );
        let safes = vec!["demo".to_string(), "demo2".to_string()];
        let mut zero = inbound(Some("0"));
        zero.valuation_complete = Some(true);
        let docs = vec![
            chain_doc("demo", "base", "100", vec![zero]),
            chain_doc("demo2", "mainnet", "50", vec![]),
        ];
        assert!(
            governed_chain_nav(
                &docs,
                &s,
                &safes,
                "mainnet",
                &crate::pipeline::tests::test_nav_store()
            )
            .is_none()
        );
        let only_dest = vec![chain_doc("demo2", "mainnet", "50", vec![])];
        assert!(
            governed_chain_nav(
                &only_dest,
                &s,
                &safes,
                "mainnet",
                &crate::pipeline::tests::test_nav_store()
            )
            .is_none(),
            "the base Safe's transfers cannot be seen without its reading"
        );
    }

    /// A transfer that landed on a governed Safe after that Safe's saved reading is missing from the
    /// reading, so its network's allocation is unknown until it is re-read (an ops-table check; no live read).
    #[test]
    fn a_landing_after_a_governed_safes_reading_makes_its_allocation_unknown() {
        let s = demo_settings_with_toml(
            r#"
[safes.demo2]
chain = "mainnet"
safe = "0x2222222222222222222222222222222222222222"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#
            .replace("{root}", env!("CARGO_MANIFEST_DIR"))
            .as_str(),
        );
        let safes = vec!["demo".to_string(), "demo2".to_string()];
        let docs = vec![
            chain_doc("demo", "base", "100", vec![]),
            chain_doc("demo2", "mainnet", "50", vec![]),
        ];
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Mutex::new(
            crate::indexer::IndexerStore::open(&dir.path().join("t.db")).unwrap(),
        );
        assert!(governed_chain_nav(&docs, &s, &safes, "mainnet", &store).is_some());
        // The docs read at a fixed time; a transfer from base landed on mainnet after that.
        let read_at = chrono::DateTime::parse_from_rfc3339("2026-10-10T00:00:00Z")
            .unwrap()
            .timestamp();
        let mut p: crate::bridges::PendingBridge = serde_json::from_value(serde_json::json!({
            "bridge":"cctp_v2","bridge_id":3,"source_chain":"base","dest_chain":"mainnet","dest_chain_id":1,
            "input_token":"0x0303030303030303030303030303030303030303","output_token":"0x0404040404040404040404040404040404040404",
            "input_amount":"1000000","min_output_amount":"1000000","output_amount":"1000000",
            "recipient":"0x2222222222222222222222222222222222222222","sent_unix":1,"state":"sent"})).unwrap();
        p.state = crate::bridges::BridgeState::Credited;
        store
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: "landed".into(),
                machine: "demo".into(),
                kind: "bridge".into(),
                status: "executed".into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: None,
                detail_json: serde_json::to_string(&p).unwrap(),
                created_unix: 1,
                updated_unix: read_at + 5,
            })
            .unwrap();
        assert!(governed_chain_nav(&docs, &s, &safes, "mainnet", &store).is_none());
        assert!(
            governed_chain_nav(&docs, &s, &safes, "base", &store).is_some(),
            "the sending network's own figure is unaffected"
        );
    }

    fn bridge_call(dest_chain: &str, bridge_id: u16) -> CallSpec {
        CallSpec::Bridge {
            order: crate::writes::BridgeOrderArgs {
                bridge_id,
                dest_chain: dest_chain.to_string(),
                recipient: None,
                input_token: "0x4200000000000000000000000000000000000006".into(),
                output_token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".into(),
                input_amount: "1000000000000000".into(),
                min_output_amount: "990000000000000".into(),
                amounts: Default::default(),
                fill_deadline_offset_s: None,
                cctp_finality: None,
            },
        }
    }

    /// Every exit of `simulate_with_policy` carries timings, including the one that failed.
    ///
    /// A source guard rather than a round trip, because a real simulate needs a live provider. If a
    /// third exit is added, this fails rather than the response quietly losing its numbers.
    #[test]
    fn every_exit_of_simulate_with_policy_is_timed() {
        let src = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/pipeline/mod.rs"),
        )
        .expect("readable source");
        let body = src
            .split_once("pub async fn simulate_with_policy(")
            .expect("the function exists")
            .1
            .split_once("\npub fn approve_hint(")
            .map(|(b, _)| b)
            .expect("a bounded body");
        // Trim at the next top-level item so this only reads simulate_with_policy.
        let body = body
            .split_once("\n#[derive(Debug, Clone, Serialize)]")
            .map_or(body, |(b, _)| b);

        let exits = body.matches("Ok(sim)").count();
        let attached = body.matches("sim.timings = Some(timings.json());").count();
        assert!(
            exits >= 2,
            "expected the success and sim_failed exits: {exits}"
        );
        assert_eq!(
            attached, exits,
            "{exits} exits from simulate_with_policy but {attached} attach timings — an untimed \
             exit is an unmeasured latency claim, which this guard exists to forbid"
        );

        // And the phases are the ones the profile needs to distinguish: the fork spin has to be separable.
        for phase in ["resolution", "simulation", "policy", "annotation"] {
            assert!(
                body.contains(&format!("timings.phase(\"{phase}\")")),
                "missing phase boundary `{phase}`"
            );
        }
    }

    /// The bridge refusals are plain words, and none sends the reader to another refused bridge.
    #[tokio::test]
    async fn the_bridge_refusals_are_plain_and_name_no_refused_bridge() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        assert!(!BRIDGE_LZ_UNAVAILABLE.contains("Across"));
        assert!(!BRIDGE_ACROSS_OFF_WORDS.contains("LayerZero"));
        let short = short_bridge_words(U256::from(1_500_000u64), Some(6), Some("USDC"));
        assert_eq!(
            short,
            "Your Safe holds 1.5 USDC, less than this transfer would send, so nothing was sent. \
             Add USDC or send a smaller amount."
        );
        assert!(!short_bridge_words(U256::ZERO, None, None).contains("ERC20"));
        // 100 USDC with a limit of 0.01%: 99.99 has to arrive. 99.05 gives up 0.95%.
        let bridge = |minimum: u64, limit: u64| {
            bridge_loss_words(
                "FENCED",
                U256::from(100_000_000u64),
                U256::from(minimum),
                U256::from(limit),
            )
        };
        assert_eq!(
            bridge(99_050_000, 1).unwrap(),
            "This move would accept a loss of up to 0.95%, and the limit for a move to another \
             network is 0.01%. Nothing was sent. Of 100 USDC, at least 99.99 USDC has to arrive: \
             give that as the minimum. If the bridge's fee is higher than that, only the Safe owner \
             can change the limit."
        );
        // Exactly the module's own limit fits, one unit less doesn't.
        assert_eq!(bridge(99_990_000, 1), None);
        assert!(bridge(99_989_999, 1).unwrap().contains("up to 0.02%"));
        assert!(bridge(99_999_999, 0).is_some() && bridge(100_000_000, 0).is_none());
        // 100.000001 USDC: the module rounds up, so 99.990001 has to arrive.
        let odd = |minimum: u64| {
            let (amount, minimum) = (U256::from(100_000_001u64), U256::from(minimum));
            bridge_loss_words("FENCED", amount, minimum, U256::from(1u64))
        };
        assert!(odd(99_990_000).unwrap().contains("at least 99.990001 USDC"));
        assert_eq!(odd(99_990_001), None);
        assert_eq!(bridge(0, 10_000), None);
        // The module checks this limit in its two guarded modes only.
        let in_mode =
            |mode| bridge_loss_words(mode, U256::from(100u64), U256::from(1u64), U256::from(1u64));
        assert!(in_mode("WALLED").is_some());
        assert_eq!(in_mode("OPEN"), None);
        assert_eq!(in_mode("UNKNOWN(7)"), None);
        let lz = resolve_call(
            &ctx,
            "demo",
            &cfg,
            &bridge_call("mainnet", crate::bridges::BridgeKind::LzV2.id()),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(lz.contains(BRIDGE_LZ_UNAVAILABLE), "{lz}");

        // Circle's transfer requires its own signed route, and gets no Across wording.
        let mut s = s.clone();
        let mut arb = s.machines["demo"].clone();
        arb.chain = "arbitrum".into();
        arb.safe = Address::repeat_byte(0x44);
        s.machines.insert("arb".into(), arb);
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let error = resolve_call(
            &ctx,
            "demo",
            &cfg,
            &bridge_call("arbitrum", crate::bridges::BridgeKind::CctpV2.id()),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(!error.contains("Across"), "{error}");
        assert!(
            error.contains("CCTP"),
            "CCTP must refuse the absent signed route: {error}"
        );
    }

    /// `resolve_call` does no chain reads for bridges; a dead RPC is fine.
    #[tokio::test]
    /// CCTP is not deferred: `resolve_call` lets it through. The claim step is a plain transaction
    /// to Circle's MessageTransmitterV2 (permissionless, since `destinationCaller` is bytes32(0)
    /// and the recipient is fixed in the attested message), so it needs no root, mandate or instruction.
    async fn resolve_call_accepts_cctp_and_still_refuses_lz() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;

        // CCTP: past the deferral gate. It may still fail later for its own reasons (a dead RPC
        // here), but not with "deferred".
        let id = crate::bridges::BridgeKind::CctpV2.id();
        let out = resolve_call(&ctx, "demo", &cfg, &bridge_call("mainnet", id)).await;
        if let Err(e) = &out {
            let m = e.to_string();
            assert!(
                !m.contains("deferred"),
                "CCTP must no longer be deferred: {m}"
            );
        }

        // LayerZero: still refused, and the message names it correctly.
        let lz = crate::bridges::BridgeKind::LzV2.id();
        let err = resolve_call(&ctx, "demo", &cfg, &bridge_call("mainnet", lz))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("LayerZero"), "{err}");
        // Plain words, naming no other bridge that may be refused as well; the eligibility read names what works.
        assert!(err.contains("get_setup_bridge_eligibility"), "{err}");
        assert!(!err.contains("Across"), "{err}");
    }

    #[tokio::test]
    async fn resolve_call_refuses_unknown_bridge_id() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let err = resolve_call(&ctx, "demo", &cfg, &bridge_call("mainnet", 99))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("99"));
    }

    #[tokio::test]
    async fn resolve_call_refuses_unknown_dest_chain() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let err = resolve_call(&ctx, "demo", &cfg, &bridge_call("not-a-chain", 3))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not-a-chain"));
    }

    /// Recipient precedence 1/3: a matching `bridge_intents` entry's explicit recipient wins even
    /// when a machine is also configured on dest_chain.
    #[tokio::test]
    async fn resolve_call_defaults_recipient_to_matching_intent() {
        let s = demo_settings_with_toml(
            r#"
[[safes.demo.bridge_intents]]
bridge_id = 3
dest_chain = "mainnet"
input_token = "0x4200000000000000000000000000000000000006"
output_token = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"
recipient = "0x1111111111111111111111111111111111111111"
[safes.demo2]
chain = "mainnet"
safe = "0x2222222222222222222222222222222222222222"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#
            .replace("{root}", env!("CARGO_MANIFEST_DIR"))
            .as_str(),
        );
        let cfg = s.machines["demo"].clone();
        let CallSpec::Bridge { order } = bridge_call("mainnet", 3) else {
            unreachable!()
        };
        assert_eq!(
            format!("{:?}", resolve_bridge_recipient(&s, &cfg, &order).unwrap()),
            "0x1111111111111111111111111111111111111111"
        );
        // An owner-set recipient that isn't a Safe there is accepted only once the module allows it;
        // unreadable here, so it fails closed with "try again", before any simulation.
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let err = resolve_call(&ctx, "demo", &cfg, &bridge_call("mainnet", 3))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("couldn't check right now"), "{err}");
    }

    /// Recipient precedence 2/3: no matching intent, but a machine is configured on dest_chain; its Safe is used.
    #[tokio::test]
    async fn resolve_call_defaults_recipient_to_dest_machine_safe() {
        let s = demo_settings_with_toml(
            r#"
[safes.demo2]
chain = "mainnet"
safe = "0x2222222222222222222222222222222222222222"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#
            .replace("{root}", env!("CARGO_MANIFEST_DIR"))
            .as_str(),
        );
        let cfg = s.machines["demo"].clone();
        let CallSpec::Bridge { order } = bridge_call("mainnet", 3) else {
            unreachable!()
        };
        let recipient = resolve_bridge_recipient(&s, &cfg, &order).unwrap();
        assert_eq!(
            format!("{recipient:?}"),
            "0x2222222222222222222222222222222222222222"
        );
        assert_eq!(
            bridge_destination(&s, &cfg, &order, recipient),
            BridgeDestination::Safe
        );
        // `resolve_call` accepts that destination: what stops it here is the missing signed route.
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let err = resolve_call(&ctx, "demo", &cfg, &CallSpec::Bridge { order })
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("CCTP"), "{err}");
    }

    /// A 429 after signing leaves the outcome unknown. The row keeps `send_unconfirmed` and its
    /// nonce, later refusals append attempts instead of overwriting it, and the same key stays blocked.
    #[tokio::test]
    async fn a_lost_send_response_keeps_its_nonce_and_blocks_a_retry() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let probe = serde_json::json!({"broadcast_probe": {"from": "0x1111111111111111111111111111111111111111",
            "chain": "base", "nonce": 41, "target": "mainnet"}, "call": "{}"});
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: "lost-1".into(),
                machine: "demo".into(),
                kind: "execute".into(),
                status: crate::reliability::status::SEND_UNCONFIRMED.into(),
                reason_code: Some("send_response_lost".into()),
                reason: Some("lost".into()),
                remediation: None,
                tx_hash: None,
                detail_json: probe.to_string(),
                created_unix: 1,
                updated_unix: 1,
            })
            .unwrap();
        let call = CallSpec::ManagePosition {
            mgmt_action: "morpho.supply.Gauntlet WETH Balanced".into(),
            mgmt_params: Default::default(),
            acct_action: None,
            acct_params: Default::default(),
        };
        let core = ExecuteArgsCore {
            sim_receipt: "sim1".into(),
            idempotency_key: "lost-1".into(),
            initiator: "agent".into(),
            target: ExecTarget::Mainnet,
        };
        let lost =
            Error::Rpc("send_transaction: HTTP 429 — the broadcast outcome is UNKNOWN".into());
        record_operation_outcome(&ctx, "demo", &core, &call, Err(&lost));
        let denied = Error::PolicyDenied {
            rule: "x".into(),
            explanation: "y".into(),
            remediation: None,
        };
        record_operation_outcome(&ctx, "demo", &core, &call, Err(&denied));

        assert!(
            crate::writes::execute::already_broadcast(&ctx.indexer, "lost-1")
                .unwrap()
                .is_some(),
            "the same key stays blocked"
        );
        let g = ctx.indexer.lock().unwrap();
        let row = g.get_operation("lost-1").unwrap().unwrap();
        assert_eq!(row.status, crate::reliability::status::SEND_UNCONFIRMED);
        assert_eq!(
            crate::reliability::parse_broadcast_probe(&row.detail_json)
                .unwrap()
                .nonce,
            41
        );
        let attempts = g.attempts("lost-1").unwrap();
        assert_eq!(
            attempts
                .iter()
                .map(|a| a.status.as_str())
                .collect::<Vec<_>>(),
            [
                crate::reliability::status::RPC_UNAVAILABLE,
                crate::reliability::status::POLICY_DENIED
            ]
        );
    }

    /// During reconcile's confirmation window a hash-less send sits at `pending` with its saved
    /// slot. A failed same-key retry must not overwrite it, or the send is forgotten before
    /// reconcile decides it.
    #[tokio::test]
    async fn a_failed_retry_never_overwrites_a_send_reconcile_is_still_checking() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let probe = serde_json::json!({"broadcast_probe": {"from": "0x1111111111111111111111111111111111111111",
            "chain": "base", "nonce": 41, "target": "mainnet", "unconsumed_since": 1}, "call": "{}"});
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: "window-1".into(),
                machine: "demo".into(),
                kind: "execute".into(),
                status: crate::reliability::status::PENDING.into(),
                reason_code: None,
                reason: Some("first unconsumed read".into()),
                remediation: None,
                tx_hash: None,
                detail_json: probe.to_string(),
                created_unix: 1,
                updated_unix: 1,
            })
            .unwrap();
        let call = CallSpec::ManagePosition {
            mgmt_action: "morpho.supply.Gauntlet WETH Balanced".into(),
            mgmt_params: Default::default(),
            acct_action: None,
            acct_params: Default::default(),
        };
        let core = ExecuteArgsCore {
            sim_receipt: "sim1".into(),
            idempotency_key: "window-1".into(),
            initiator: "agent".into(),
            target: ExecTarget::Mainnet,
        };
        let denied = Error::PolicyDenied {
            rule: "x".into(),
            explanation: "y".into(),
            remediation: None,
        };
        record_operation_outcome(&ctx, "demo", &core, &call, Err(&denied));
        let g = ctx.indexer.lock().unwrap();
        let row = g.get_operation("window-1").unwrap().unwrap();
        assert_eq!(row.status, crate::reliability::status::PENDING);
        let p = crate::reliability::parse_broadcast_probe(&row.detail_json).unwrap();
        assert_eq!((p.nonce, p.unconsumed_since), (41, Some(1)));
        assert_eq!(g.attempts("window-1").unwrap().len(), 1);
    }

    /// A successful bridge send is not settlement: `record_operation_outcome` records it as a
    /// `bridge` kind, `pending` status, with the initial `PendingBridge` ledger entry (state `Sent`)
    /// built from the order and the decoded `AcrossDeposit` event. A bridge send emits neither
    /// `Swap` nor `PositionManaged`, so no bleed observation is recorded for it.
    #[tokio::test]
    async fn record_operation_outcome_bridge_success_is_pending_with_ledger_and_no_bleed_obs() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let order = crate::writes::BridgeOrderArgs {
            bridge_id: 1,
            dest_chain: "mainnet".into(),
            recipient: Some("0x1111111111111111111111111111111111111111".into()),
            input_token: "0x4200000000000000000000000000000000000006".into(),
            output_token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".into(),
            input_amount: "1000000000000000".into(),
            min_output_amount: "990000000000000".into(),
            amounts: Default::default(),
            fill_deadline_offset_s: None,
            cctp_finality: None,
        };
        let call = CallSpec::Bridge { order };
        let result = ExecutionResult {
            timings: None,
            idempotency_key: "idem-bridge-1".into(),
            duplicate: false,
            status: "success".into(),
            tx_hash: Some("0xdeadbeef".into()),
            gas_used: Some(100_000),
            gas: None,
            block: Some(123),
            decoded_events: vec![serde_json::json!({
                "event": "AcrossDeposit",
                "deposit_id": "42",
                "dest_chain_id": 1u64,
                "input_amount": "1000000000000000",
                "output_amount": "995000000000000",
                "fill_deadline": 1_800_003_600i64,
            })],
            error: None,
            notes: None,
            core_order: None,
            core_transfer: None,
        };
        let core = ExecuteArgsCore {
            sim_receipt: "sim1".into(),
            idempotency_key: "idem-bridge-1".into(),
            initiator: "agent".into(),
            target: ExecTarget::Mainnet,
        };
        let res: Result<ExecOutcome> = Ok(ExecOutcome::Executed(result));
        record_operation_outcome(&ctx, "demo", &core, &call, res.as_ref());

        let row = ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation("idem-bridge-1")
            .unwrap()
            .expect("op recorded");
        assert_eq!(row.kind, "bridge");
        assert_eq!(row.status, crate::reliability::status::PENDING);
        let detail: crate::bridges::PendingBridge = serde_json::from_str(&row.detail_json).unwrap();
        assert_eq!(detail.deposit_id.as_deref(), Some("42"));
        assert_eq!(detail.state, crate::bridges::BridgeState::Sent);
        assert_eq!(detail.fill_deadline_unix, Some(1_800_003_600));

        let obs = ctx
            .indexer
            .lock()
            .unwrap()
            .bleed_observations_since("demo", 0)
            .unwrap();
        assert!(
            obs.is_empty(),
            "a bridge send must never produce a bleed observation: {obs:?}"
        );
    }

    /// The shared outcome hook (the agent's execute and the owner-approved execution both end
    /// here, via `record_operation_outcome`) records a declared request, clears it on the declared
    /// collect, and ignores a revert, a failed outcome, a replay and an undeclared verb.
    ///
    /// The hook goes through `governed_declaration`, the same governed lookup
    /// `starts_declared_exit` uses, so the fixture package must also be set as the position's governor.
    /// A test-fork execution lives on an ephemeral fork, so it must never touch the durable
    /// pending-collect record of the real Safe: a test-fork request records nothing, and a
    /// test-fork collect clears nothing.
    #[tokio::test]
    async fn a_test_fork_execution_never_touches_the_pending_record() {
        use crate::pending_collect::{
            PendingCollectStore,
            test_support::{POS, install_async_fixture},
        };
        let dir = tempfile::tempdir().unwrap();
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        s.state_dir = Some(dir.path().to_path_buf());
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
            "demo".to_string(),
            crate::setup::requirements::tests_support::base_lib().await,
        )]));
        install_async_fixture(&s);
        set_governor(&mut ctx, "demo", POS, "dialectic/made-up");
        let store = PendingCollectStore::under(&s.state_dir());
        let run = |key: &str, verb: &str, target: ExecTarget| {
            let core = ExecuteArgsCore {
                sim_receipt: "sim1".into(),
                idempotency_key: key.into(),
                initiator: "agent".into(),
                target,
            };
            let call = CallSpec::ManagePosition {
                mgmt_action: format!("morpho.{verb}.Gauntlet WETH Balanced"),
                mgmt_params: Default::default(),
                acct_action: None,
                acct_params: Default::default(),
            };
            let out = ExecOutcome::Executed(ExecutionResult {
                timings: None,
                idempotency_key: key.into(),
                duplicate: false,
                status: "success".into(),
                tx_hash: Some("0xabc".into()),
                gas_used: Some(1),
                gas: None,
                block: Some(1),
                decoded_events: vec![],
                error: None,
                notes: None,
                core_order: None,
                core_transfer: None,
            });
            record_operation_outcome(&ctx, "demo", &core, &call, Ok(&out));
        };

        run("fork-r", "redeem_vault_relative", ExecTarget::Dev);
        assert!(
            store.list("demo").unwrap().is_empty(),
            "a test-fork request records nothing"
        );

        run("main-r", "redeem_vault_relative", ExecTarget::Mainnet);
        assert_eq!(
            store.list("demo").unwrap().len(),
            1,
            "a mainnet request records"
        );
        run("fork-c", "emergency_redeem_vault_v2", ExecTarget::Dev);
        assert_eq!(
            store.list("demo").unwrap().len(),
            1,
            "a test-fork collect clears nothing"
        );
    }

    #[tokio::test]
    async fn a_declared_request_is_recorded_and_its_collect_clears_it() {
        use crate::pending_collect::{
            PendingCollectStore,
            test_support::{POS, install_async_fixture},
        };
        let dir = tempfile::tempdir().unwrap();
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        s.state_dir = Some(dir.path().to_path_buf());
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
            "demo".to_string(),
            crate::setup::requirements::tests_support::base_lib().await,
        )]));
        install_async_fixture(&s);
        set_governor(&mut ctx, "demo", POS, "dialectic/made-up");
        let store = PendingCollectStore::under(&s.state_dir());
        let core = |key: &str| ExecuteArgsCore {
            sim_receipt: "sim1".into(),
            idempotency_key: key.into(),
            initiator: "agent".into(),
            target: ExecTarget::Mainnet,
        };
        let call = |verb: &str| CallSpec::ManagePosition {
            mgmt_action: format!("morpho.{verb}.Gauntlet WETH Balanced"),
            mgmt_params: Default::default(),
            acct_action: None,
            acct_params: Default::default(),
        };
        let done = |key: &str, status: &str, duplicate: bool| {
            ExecOutcome::Executed(ExecutionResult {
                timings: None,
                idempotency_key: key.into(),
                duplicate,
                status: status.into(),
                tx_hash: Some("0xabc".into()),
                gas_used: Some(1),
                gas: None,
                block: Some(1),
                decoded_events: vec![],
                error: None,
                notes: None,
                core_order: None,
                core_transfer: None,
            })
        };
        let run = |key: &str, verb: &str, status: &str, duplicate: bool| {
            let out = done(key, status, duplicate);
            record_operation_outcome(&ctx, "demo", &core(key), &call(verb), Ok(&out));
        };

        // A failed outcome (no broadcast at all) records nothing.
        let failed = Error::Config("boom".into());
        record_operation_outcome(
            &ctx,
            "demo",
            &core("rerr"),
            &call("redeem_vault_relative"),
            Err(&failed),
        );
        assert!(
            store.list("demo").unwrap().is_empty(),
            "a failed outcome records nothing"
        );

        run("r0", "redeem_vault_relative", "reverted", false);
        assert!(
            store.list("demo").unwrap().is_empty(),
            "a revert records nothing"
        );
        run("r1", "redeem_vault_relative", "success", false);
        let recs = store.list("demo").unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(
            (
                recs[0].position_id.as_str(),
                recs[0].instruction_key.as_str(),
                recs[0].request_verb.as_str(),
                recs[0].collect_verb.as_str()
            ),
            (
                POS,
                "made-up-key",
                "redeem_vault_relative",
                "emergency_redeem_vault_v2"
            )
        );
        run("c1", "emergency_redeem_vault_v2", "success", true);
        assert_eq!(
            store.list("demo").unwrap().len(),
            1,
            "a replayed collect clears nothing"
        );
        run("d1", "deposit_vault", "success", false);
        assert_eq!(
            store.list("demo").unwrap().len(),
            1,
            "an undeclared verb changes nothing"
        );
        run("c2", "emergency_redeem_vault_v2", "success", false);
        assert!(
            store.list("demo").unwrap().is_empty(),
            "the declared collect clears it"
        );
    }

    /// The documented idempotent-retry path must never clobber a live bridge tracker row, in either
    /// direction. (a) A duplicate success replay returns the original result; re-recording it would
    /// rewind a row the resolver already advanced to `executed`/Credited back to `pending`/Sent
    /// (a permanent NAV double-count). (b) A failed retry under the same idempotency_key (e.g. stale
    /// sim_receipt) would classify as a terminal failure and destroy the PendingBridge detail of an
    /// in-flight bridge. (c) Control: a fresh failure with no prior row still records normally.
    #[tokio::test]
    async fn retry_never_clobbers_live_bridge_op_row() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let order = crate::writes::BridgeOrderArgs {
            bridge_id: 1,
            dest_chain: "mainnet".into(),
            recipient: Some("0x1111111111111111111111111111111111111111".into()),
            input_token: "0x4200000000000000000000000000000000000006".into(),
            output_token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".into(),
            input_amount: "1000000000000000".into(),
            min_output_amount: "990000000000000".into(),
            amounts: Default::default(),
            fill_deadline_offset_s: None,
            cctp_finality: None,
        };
        let call = CallSpec::Bridge { order };
        let result = ExecutionResult {
            timings: None,
            idempotency_key: "idem-clobber".into(),
            duplicate: false,
            status: "success".into(),
            tx_hash: Some("0xdeadbeef".into()),
            gas_used: Some(100_000),
            gas: None,
            block: Some(123),
            decoded_events: vec![serde_json::json!({
                "event": "AcrossDeposit",
                "deposit_id": "42",
                "dest_chain_id": 1u64,
                "input_amount": "1000000000000000",
                "output_amount": "995000000000000",
                "fill_deadline": 1_800_003_600i64,
            })],
            error: None,
            notes: None,
            core_order: None,
            core_transfer: None,
        };
        let core = ExecuteArgsCore {
            sim_receipt: "sim1".into(),
            idempotency_key: "idem-clobber".into(),
            initiator: "agent".into(),
            target: ExecTarget::Dev,
        };
        record_operation_outcome(
            &ctx,
            "demo",
            &core,
            &call,
            Ok(&ExecOutcome::Executed(result.clone())),
        );

        // Simulate the resolver having since credited the bridge.
        {
            let guard = ctx.indexer.lock().unwrap();
            let mut row = guard
                .get_operation("idem-clobber")
                .unwrap()
                .expect("recorded");
            let mut detail: crate::bridges::PendingBridge =
                serde_json::from_str(&row.detail_json).unwrap();
            detail.state = crate::bridges::BridgeState::Credited;
            row.status = crate::reliability::status::EXECUTED.to_string();
            row.detail_json = serde_json::to_string(&detail).unwrap();
            guard.record_operation(&row).unwrap();
        }

        // (a) Duplicate replay: the row must stay exactly as the resolver left it.
        let mut dup = result.clone();
        dup.duplicate = true;
        record_operation_outcome(&ctx, "demo", &core, &call, Ok(&ExecOutcome::Executed(dup)));
        let after = ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation("idem-clobber")
            .unwrap()
            .unwrap();
        assert_eq!(
            after.status,
            crate::reliability::status::EXECUTED,
            "duplicate replay rewound the op row"
        );
        let d: crate::bridges::PendingBridge = serde_json::from_str(&after.detail_json).unwrap();
        assert_eq!(
            d.state,
            crate::bridges::BridgeState::Credited,
            "duplicate replay rewound the bridge state"
        );

        // (b) Failed retry over the live row: also untouched.
        record_operation_outcome(
            &ctx,
            "demo",
            &core,
            &call,
            Err(&crate::error::Error::SimulationRequired),
        );
        let after = ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation("idem-clobber")
            .unwrap()
            .unwrap();
        assert_eq!(
            after.status,
            crate::reliability::status::EXECUTED,
            "failed retry clobbered the op row"
        );
        let d: crate::bridges::PendingBridge = serde_json::from_str(&after.detail_json).unwrap();
        assert_eq!(
            d.state,
            crate::bridges::BridgeState::Credited,
            "failed retry destroyed the PendingBridge detail"
        );

        // (c) A fresh failure with no prior row still records (never-silent).
        let core_fresh = ExecuteArgsCore {
            sim_receipt: "sim2".into(),
            idempotency_key: "idem-fresh-fail".into(),
            initiator: "agent".into(),
            target: ExecTarget::Dev,
        };
        record_operation_outcome(
            &ctx,
            "demo",
            &core_fresh,
            &call,
            Err(&crate::error::Error::SimulationRequired),
        );
        let fresh = ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation("idem-fresh-fail")
            .unwrap();
        assert!(
            fresh.is_some(),
            "a fresh failure must still be recorded (never-silent)"
        );
        assert_eq!(
            fresh.unwrap().status,
            crate::reliability::status::PRECONDITION_MISSING
        );
    }

    #[tokio::test]
    async fn explicit_bridge_recipient_binds_resolved_call_and_pending_ledger() {
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let explicit = Address::repeat_byte(0x33);
        // Every recipient is a configured Safe on the destination, so it is accepted without reading
        // the module's allowance.
        let intent = Address::repeat_byte(0x22);
        let destination = Address::repeat_byte(0x22);
        let mut dest = s.machines["demo"].clone();
        dest.chain = "mainnet".into();
        dest.safe = destination;
        s.machines.insert("destination".into(), dest.clone());
        dest.safe = explicit;
        s.machines.insert("destination-2".into(), dest);
        s.machines.get_mut("demo").unwrap().bridge_intents.clear();
        s.machines
            .get_mut("demo")
            .unwrap()
            .bridge_intents
            .push(crate::settings::BridgeIntent {
                bridge_id: 1,
                dest_chain: "mainnet".into(),
                input_token: "0x4200000000000000000000000000000000000006"
                    .parse()
                    .unwrap(),
                output_token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"
                    .parse()
                    .unwrap(),
                recipient: Some(intent),
            });
        let cfg = s.machines["demo"].clone();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        for (index, recipient) in [Some(format!("{explicit:?}")), None]
            .into_iter()
            .enumerate()
        {
            let CallSpec::Bridge { mut order } = bridge_call("mainnet", 1) else {
                unreachable!()
            };
            order.recipient = recipient;
            let original = CallSpec::Bridge {
                order: order.clone(),
            };
            // A transfer sent by an earlier Orbit: only what is recorded about it is checked here.
            let executed = resolve_bridge_recipient(&s, &cfg, &order).unwrap();
            let expected = if index == 0 { explicit } else { intent };
            assert_eq!(executed, expected);
            let result: ExecutionResult = serde_json::from_value(serde_json::json!({
                "idempotency_key":format!("recipient-{index}"), "duplicate":false,
                "status":"success", "tx_hash":"0xdeadbeef", "block":123,
                "decoded_events":[{"event":"AcrossDeposit","deposit_id":"42","dest_chain_id":1,"output_amount":"995000000000000","fill_deadline":1800003600i64}]
            })).unwrap();
            let core = ExecuteArgsCore {
                sim_receipt: "fixture".into(),
                idempotency_key: result.idempotency_key.clone(),
                initiator: "agent".into(),
                target: ExecTarget::Dev,
            };
            record_operation_outcome(
                &ctx,
                "demo",
                &core,
                &original,
                Ok(&ExecOutcome::Executed(result)),
            );
            let row = ctx
                .indexer
                .lock()
                .unwrap()
                .get_operation(&core.idempotency_key)
                .unwrap()
                .unwrap();
            let pending: crate::bridges::PendingBridge =
                serde_json::from_str(&row.detail_json).unwrap();
            assert_eq!(pending.recipient.parse::<Address>().unwrap(), expected);
            assert_eq!(pending.deposit_id.as_deref(), Some("42"));
            assert_eq!(pending.state, crate::bridges::BridgeState::Sent);
        }
        let CallSpec::Bridge { mut order } = bridge_call("mainnet", 1) else {
            unreachable!()
        };
        for invalid in ["not-an-address", "", "0x1234"] {
            order.recipient = Some(invalid.into());
            assert!(resolve_bridge_recipient(&s, &cfg, &order).is_err());
        }
    }

    /// Recipient precedence 3/3: no matching intent, no dest machine; the own-Safe fallback is
    /// refused before any simulation, since nothing of this setup exists there to track or claim the money.
    #[tokio::test]
    async fn resolve_call_refuses_a_destination_with_no_safe() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let err = resolve_call(&ctx, "demo", &cfg, &bridge_call("mainnet", 3))
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                Error::InputRefused {
                    code: "bridge_destination_no_safe",
                    ..
                }
            ),
            "{err:?}"
        );
    }

    // Provenance-aware feed_facts (overlap merges).

    /// Two governing feeds for one position: the merge is most-conservative: smallest exit capacity
    /// binds, any deposit_open=false wins, any self_issued sticks.
    #[tokio::test]
    async fn feed_facts_overlap_most_conservative() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        const PID: &str = "shared-pos";

        // Provenance: PID governed by two feed-bearing packages on "demo".
        let mut prov_entry = crate::packages::provenance::MachineProvenance {
            feed_packages: vec!["pkg/a".into(), "pkg/b".into()],
            ..Default::default()
        };
        prov_entry.governors.insert(
            PID.into(),
            vec![
                crate::packages::provenance::PackageRef {
                    package_id: "pkg/a".into(),
                    has_feed: true,
                    directions: Default::default(),
                    egress: vec![],
                },
                crate::packages::provenance::PackageRef {
                    package_id: "pkg/b".into(),
                    has_feed: true,
                    directions: Default::default(),
                    egress: vec![],
                },
            ],
        );
        let mut map = crate::packages::provenance::ProvenanceMap::new();
        map.insert("demo".into(), prov_entry);
        ctx.provenance = std::sync::Arc::new(std::sync::RwLock::new(map));

        let payload =
            |exit_cap: &str, deposit_open: bool, self_issued: bool| -> crate::feed::PositionFeed {
                serde_json::from_value(serde_json::json!({
                    "schema_version": "1", "position_id": PID, "chain_id": 8453u64,
                    "as_of": "2026-07-22T00:00:00Z", "ttl_s": 900, "risk_status": "normal",
                    "capacity": { "deposit_open": deposit_open },
                    "liquidity": { "exit_capacity_24h": exit_cap, "currency": "USD" },
                    "self_issued": self_issued,
                }))
                .unwrap()
            };
        let now = chrono::Utc::now().timestamp();
        let seed = |pkg: &str, p: crate::feed::PositionFeed| {
            let mut f = crate::feed::MachineFeed::default();
            f.positions.insert(PID.into(), p);
            f.last_success_unix = Some(now - 5);
            ctx.feed.insert_package_for_test("demo", pkg, f);
        };
        // Curator A: generous estimate, deposits open. Curator B: tighter estimate, deposits closed, self-issued.
        seed("pkg/a", payload("1000000", true, false));
        seed("pkg/b", payload("250000", false, true));

        // acct_ccy = ZERO (USD reference), 6 decimals like USDC.
        let facts = feed_facts(&ctx, "demo", Some(PID), Address::ZERO, 6).expect("facts");
        assert_eq!(facts.deposit_open, Some(false), "any closed wins");
        assert!(facts.self_issued, "any self-issued sticks");
        let cap = facts.exit_capacity_raw.expect("capacity merged");
        assert_eq!(
            cap,
            parse_amount("250000", 6).unwrap(),
            "min estimate binds"
        );
        assert!(!facts.missing);

        // A withdrawal queue with nothing ready gives the limit no figure. An amount of zero would
        // refuse every deposit.
        let queue: crate::feed::PositionFeed = serde_json::from_value(serde_json::json!({
            "schema_version": "1", "position_id": PID, "chain_id": 8453u64,
            "as_of": "2026-12-23T15:00:00Z", "ttl_s": 900, "risk_status": "normal",
            "exit_queue": {"waiting_requests": 3, "fixed_wait_hours": 24,
                "as_of": "2026-12-23T15:00:00Z"},
        }))
        .unwrap();
        seed("pkg/a", queue.clone());
        seed("pkg/b", queue);
        let facts = feed_facts(&ctx, "demo", Some(PID), Address::ZERO, 6).expect("facts");
        assert_eq!(facts.exit_capacity_raw, None);
        // The simulation says it before a deposit and with a request, and for nothing else.
        assert_eq!(exit_notes(&ctx, "demo", Some(PID), true, false).len(), 1);
        assert_eq!(exit_notes(&ctx, "demo", Some(PID), false, true).len(), 1);
        assert!(exit_notes(&ctx, "demo", Some(PID), false, false).is_empty());
        assert!(exit_notes(&ctx, "demo", None, true, false).is_empty());
        assert!(!facts.missing);

        // Ungoverned position on the same machine: no facts at all.
        assert!(feed_facts(&ctx, "demo", Some("other-pos"), Address::ZERO, 6).is_none());

        // Absent from every governing feed that has fetched: missing=true.
        let mut prov_entry2 = crate::packages::provenance::MachineProvenance {
            feed_packages: vec!["pkg/a".into()],
            ..Default::default()
        };
        prov_entry2.governors.insert(
            "gone-pos".into(),
            vec![crate::packages::provenance::PackageRef {
                package_id: "pkg/a".into(),
                has_feed: true,
                directions: Default::default(),
                egress: vec![],
            }],
        );
        ctx.provenance
            .write()
            .unwrap()
            .insert("demo".into(), prov_entry2);
        let facts = feed_facts(&ctx, "demo", Some("gone-pos"), Address::ZERO, 6).expect("facts");
        assert!(
            facts.missing,
            "silence from the governing feed is not consent"
        );
    }

    /// A position its package declares `market_data: "none"`: the feed's silence gives no facts
    /// (not `missing`), and a row the curator does serve for it still counts.
    #[tokio::test]
    async fn feed_facts_for_a_position_declared_without_curator_data() {
        use crate::packages::test_support::*;
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        const PID: &str = "dialectic/usd-yield-pos-b";
        let mut v = demo_manifest("dialectic/usd-yield", Some("https://feed.example"));
        v["chains"]["8453"]["positions"][1]["market_data"] = serde_json::json!("none");
        sign_manifest(&mut v, VECTORS_KEY);
        let m = crate::packages::verify_manifest(&v).unwrap();
        let pkg = crate::packages::registry::InstalledPackage {
            package_id: m.package_id.clone(),
            version: m.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest: m,
            content_hash: None,
            signed_manifest: None,
        };
        let mut map = crate::packages::provenance::ProvenanceMap::new();
        map.insert(
            "demo".into(),
            crate::packages::provenance::build(8453, &[], &[pkg]),
        );
        ctx.provenance = std::sync::Arc::new(std::sync::RwLock::new(map));

        let now = chrono::Utc::now().timestamp();
        let silent = crate::feed::MachineFeed {
            last_success_unix: Some(now - 5),
            ..Default::default()
        };
        ctx.feed
            .insert_package_for_test("demo", "dialectic/usd-yield", silent.clone());
        assert!(
            feed_facts(&ctx, "demo", Some(PID), Address::ZERO, 6).is_none(),
            "silence about a position declared without curator data is not `missing`"
        );

        let mut serving = silent;
        serving.positions.insert(
            PID.into(),
            serde_json::from_value(serde_json::json!({
                "schema_version": "1", "position_id": PID, "chain_id": 8453u64,
                "as_of": "2026-11-30T00:00:00Z", "ttl_s": 900, "risk_status": "normal",
                "capacity": { "deposit_open": false },
            }))
            .unwrap(),
        );
        ctx.feed
            .insert_package_for_test("demo", "dialectic/usd-yield", serving);
        let facts = feed_facts(&ctx, "demo", Some(PID), Address::ZERO, 6).expect("served row");
        assert_eq!(facts.deposit_open, Some(false), "a served row still counts");
        assert!(!facts.missing);
    }

    use super::test_support::set_governor;

    /// The fact comes from the position's governing installed package (`ctx.provenance`, scoped
    /// like `manifest_direction`), never from a raw, ungated registry scan. The fixture rootfile's
    /// `redeem_vault_relative` is declared as a request by a made-up instruction key; `deposit_vault` is not.
    #[tokio::test]
    async fn a_declared_request_verb_is_marked_as_starting_an_exit() {
        const PID: &str = "139413950872178327618780794029720272648";
        let dir = tempfile::tempdir().unwrap();
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        s.state_dir = Some(dir.path().to_path_buf());
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
            "demo".to_string(),
            crate::setup::requirements::tests_support::base_lib().await,
        )]));
        let call = |verb: &str| CallSpec::ManagePosition {
            mgmt_action: format!("morpho.{verb}.Gauntlet WETH Balanced"),
            mgmt_params: Default::default(),
            acct_action: None,
            acct_params: Default::default(),
        };
        assert!(
            !starts_declared_exit(&ctx, "demo", &call("redeem_vault_relative")),
            "no package: no declaration"
        );
        crate::packages::test_support::install_async_request_package(s.registry_dir(), "demo");
        assert!(
            !starts_declared_exit(&ctx, "demo", &call("redeem_vault_relative")),
            "installed but not yet a recognized GOVERNOR of the position: must not count"
        );
        set_governor(&mut ctx, "demo", PID, "dialectic/made-up");
        assert!(starts_declared_exit(
            &ctx,
            "demo",
            &call("redeem_vault_relative")
        ));
        assert!(!starts_declared_exit(&ctx, "demo", &call("deposit_vault")));
        assert!(
            !starts_declared_exit(&ctx, "demo", &call("emergency_redeem_vault_v2")),
            "the collect is a decrease, not a request"
        );
    }

    /// A declared collect reports whether its request record is open; every other verb reports `None`.
    #[tokio::test]
    async fn a_declared_collect_reports_whether_its_record_is_open() {
        const PID: &str = "139413950872178327618780794029720272648";
        let dir = tempfile::tempdir().unwrap();
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        s.state_dir = Some(dir.path().to_path_buf());
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
            "demo".to_string(),
            crate::setup::requirements::tests_support::base_lib().await,
        )]));
        let call = |verb: &str| CallSpec::ManagePosition {
            mgmt_action: format!("morpho.{verb}.Gauntlet WETH Balanced"),
            mgmt_params: Default::default(),
            acct_action: None,
            acct_params: Default::default(),
        };
        let collect = call("emergency_redeem_vault_v2");
        assert_eq!(
            declared_collect_record(&ctx, "demo", &collect),
            None,
            "no package: not a declared collect"
        );
        crate::packages::test_support::install_async_request_package(s.registry_dir(), "demo");
        set_governor(&mut ctx, "demo", PID, "dialectic/made-up");
        assert_eq!(declared_collect_record(&ctx, "demo", &collect), Some(false));
        crate::pending_collect::PendingCollectStore::under(&s.state_dir())
            .record(
                "demo",
                crate::pending_collect::PendingCollect {
                    position_id: PID.into(),
                    instruction_key: "made-up-key".into(),
                    request_verb: "redeem_vault_relative".into(),
                    collect_verb: "emergency_redeem_vault_v2".into(),
                    requested_unix: 1,
                },
            )
            .unwrap();
        assert_eq!(declared_collect_record(&ctx, "demo", &collect), Some(true));
        assert_eq!(
            declared_collect_record(&ctx, "demo", &call("redeem_vault_relative")),
            None
        );
        assert_eq!(
            declared_collect_record(&ctx, "demo", &call("deposit_vault")),
            None
        );
    }

    /// The stale-price refusal names the position by its governing curator's label and says which
    /// way the refused action moves it. An ungoverned position gets the unnamed sentence, never an address.
    #[tokio::test]
    async fn a_stale_price_refusal_names_the_position_and_the_way_it_moves() {
        const PID: &str = "139413950872178327618780794029720272648";
        let dir = tempfile::tempdir().unwrap();
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        s.state_dir = Some(dir.path().to_path_buf());
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
            "demo".to_string(),
            crate::setup::requirements::tests_support::base_lib().await,
        )]));
        let call = |verb: &str| CallSpec::ManagePosition {
            mgmt_action: format!("morpho.{verb}.Gauntlet WETH Balanced"),
            mgmt_params: Default::default(),
            acct_action: None,
            acct_params: Default::default(),
        };
        let decoded = |code: &str| crate::writes::DecodedError {
            code: code.into(),
            selector: "0xe03d387d".into(),
            explanation: "The oracle feed has not updated within its staleness threshold.".into(),
            remediation: None,
            raw: "0xe03d387d".into(),
            known: true,
            details: None,
        };
        let words = |ctx: &PipelineCtx, verb: &str| {
            module_refusal(ctx, "demo", &call(verb), Some(&decoded("price_feed_stale")))
                .map(|r| r.status_for_the_user)
        };
        assert_eq!(
            words(&ctx, "redeem_vault_relative").as_deref(),
            Some(
                "This change is paused while a price it relies on is out of date. It resumes when the price updates."
            ),
            "ungoverned: no label"
        );
        crate::packages::test_support::install_async_request_package(s.registry_dir(), "demo");
        set_governor(&mut ctx, "demo", PID, "dialectic/made-up");
        assert_eq!(
            words(&ctx, "redeem_vault_relative").as_deref(),
            Some(
                "Withdrawals from Vault A are paused while its price is out of date. They resume when the price updates."
            )
        );
        assert_eq!(
            words(&ctx, "deposit_vault").as_deref(),
            Some(
                "Deposits into Vault A are paused while its price is out of date. They resume when the price updates."
            )
        );
        assert!(
            module_refusal(
                &ctx,
                "demo",
                &call("redeem_vault_relative"),
                Some(&decoded("vault_paused"))
            )
            .is_none()
        );
        assert!(module_refusal(&ctx, "demo", &call("redeem_vault_relative"), None).is_none());
    }

    /// A package that declares the matching request pair but does not govern this position (a
    /// different, unrelated package governs it) must not start an exit. `declaration_for` only sees
    /// governing packages.
    #[tokio::test]
    async fn a_non_governing_packages_request_declaration_does_not_count() {
        const PID: &str = "139413950872178327618780794029720272648";
        let dir = tempfile::tempdir().unwrap();
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        s.state_dir = Some(dir.path().to_path_buf());
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
            "demo".to_string(),
            crate::setup::requirements::tests_support::base_lib().await,
        )]));
        crate::packages::test_support::install_async_request_package(s.registry_dir(), "demo");
        // A different package governs the position; "dialectic/made-up" (the one whose manifest
        // declares the request) does not.
        set_governor(&mut ctx, "demo", PID, "dialectic/someone-else");
        let call = CallSpec::ManagePosition {
            mgmt_action: "morpho.redeem_vault_relative.Gauntlet WETH Balanced".into(),
            mgmt_params: Default::default(),
            acct_action: None,
            acct_params: Default::default(),
        };
        assert!(
            !starts_declared_exit(&ctx, "demo", &call),
            "the declaring package does not govern this position: must not count"
        );
    }

    /// A governing package whose `async_actions` fails its own consistency rule
    /// (`async_actions::validate`, here the collect verb is left with no declared direction, so it
    /// is not `decrease`) must not start an exit either.
    #[tokio::test]
    async fn an_inconsistent_packages_request_declaration_does_not_count() {
        use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};
        const PID: &str = "139413950872178327618780794029720272648";
        let dir = tempfile::tempdir().unwrap();
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        s.state_dir = Some(dir.path().to_path_buf());
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
            "demo".to_string(),
            crate::setup::requirements::tests_support::base_lib().await,
        )]));
        let mut v = demo_manifest("dialectic/inconsistent", None);
        v["chains"]["8453"]["positions"][0]["positionId"] = serde_json::json!(PID);
        v["chains"]["8453"]["positions"][0]["instructionKey"] = serde_json::json!("made-up-key");
        // No `directions` override: `emergency_redeem_vault_v2` (the collect) is left undeclared, so
        // `validate` refuses this manifest, which is self-inconsistent by construction.
        v["async_actions"] = serde_json::json!({ "made-up-key": [{
            "request": ["redeem_vault_relative"], "collect": "emergency_redeem_vault_v2" }] });
        sign_manifest(&mut v, VECTORS_KEY);
        let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
        assert!(
            crate::packages::async_actions::validate(&manifest).is_err(),
            "fixture must actually be inconsistent"
        );
        crate::packages::registry::PackageRegistry::new(s.registry_dir())
            .install(
                "demo",
                crate::packages::registry::InstalledPackage {
                    package_id: "dialectic/inconsistent".into(),
                    version: "1.0.0".into(),
                    installed_at_unix: 0,
                    api_key: None,
                    manifest,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
        set_governor(&mut ctx, "demo", PID, "dialectic/inconsistent");
        let call = CallSpec::ManagePosition {
            mgmt_action: "morpho.redeem_vault_relative.Gauntlet WETH Balanced".into(),
            mgmt_params: Default::default(),
            acct_action: None,
            acct_params: Default::default(),
        };
        assert!(
            !starts_declared_exit(&ctx, "demo", &call),
            "the governing package's async_actions is self-inconsistent: must not count"
        );
    }

    /// The deposit warning. It speaks only for a deposit (the call resolves to `increase`) into a
    /// position whose governing, validate-passing package declares `async_actions`, and only when
    /// the Safe's handler slot was read and is empty. A request or collect leg on the same
    /// position never carries it; neither does a non-governed one.
    #[tokio::test]
    async fn a_deposit_into_a_declared_position_warns_when_the_safe_cannot_receive_receipts() {
        use alloy::providers::{Provider, ProviderBuilder, mock::Asserter};
        const PID: &str = "139413950872178327618780794029720272648";
        let dir = tempfile::tempdir().unwrap();
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        s.state_dir = Some(dir.path().to_path_buf());
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
            "demo".to_string(),
            crate::setup::requirements::tests_support::base_lib().await,
        )]));
        let call = |verb: &str| CallSpec::ManagePosition {
            mgmt_action: format!("morpho.{verb}.Gauntlet WETH Balanced"),
            mgmt_params: Default::default(),
            acct_action: None,
            acct_params: Default::default(),
        };
        let safe = Address::repeat_byte(0x5a);
        let empty = || {
            let a = Asserter::new();
            a.push_success(&U256::ZERO);
            ProviderBuilder::new().connect_mocked_client(a).erased()
        };
        crate::packages::test_support::install_async_request_package(s.registry_dir(), "demo");
        assert!(
            exit_receipt_warning(&ctx, "demo", &call("deposit_vault"), safe, &empty())
                .await
                .is_none(),
            "installed but not a recognized GOVERNOR of the position: no warning"
        );
        set_governor(&mut ctx, "demo", PID, "dialectic/made-up");
        let w = exit_receipt_warning(&ctx, "demo", &call("deposit_vault"), safe, &empty())
            .await
            .expect("a deposit into a declared position, empty slot: warned");
        assert_eq!(w["warning"], crate::safe_fallback::MISSING_FOR_THE_USER);
        assert_eq!(w["fallback_handler_set"], false);
        for leg in ["redeem_vault_relative", "emergency_redeem_vault_v2"] {
            assert!(
                exit_receipt_warning(&ctx, "demo", &call(leg), safe, &empty())
                    .await
                    .is_none(),
                "`{leg}` is a request/collect leg, not a deposit: no warning"
            );
        }
        let set = {
            let a = Asserter::new();
            a.push_success(&U256::from_be_slice(
                crate::onboard::deploy::SAFE_FALLBACK_HANDLER
                    .into_word()
                    .as_slice(),
            ));
            ProviderBuilder::new().connect_mocked_client(a).erased()
        };
        assert!(
            exit_receipt_warning(&ctx, "demo", &call("deposit_vault"), safe, &set)
                .await
                .is_none(),
            "a handler is set: no warning"
        );
        assert!(
            exit_receipt_warning(
                &ctx,
                "demo",
                &call("deposit_vault"),
                Address::ZERO,
                &empty()
            )
            .await
            .is_none(),
            "a placeholder Safe has no slot to read"
        );
    }

    fn bridge_success(key: &str) -> (CallSpec, ExecOutcome) {
        let order = crate::writes::BridgeOrderArgs {
            bridge_id: 1,
            dest_chain: "mainnet".into(),
            recipient: Some("0x1111111111111111111111111111111111111111".into()),
            input_token: "0x4200000000000000000000000000000000000006".into(),
            output_token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".into(),
            input_amount: "1000000000000000".into(),
            min_output_amount: "990000000000000".into(),
            amounts: Default::default(),
            fill_deadline_offset_s: None,
            cctp_finality: None,
        };
        let result = ExecutionResult {
            timings: None,
            idempotency_key: key.into(),
            duplicate: false,
            status: "success".into(),
            tx_hash: Some(format!("{}", alloy::primitives::B256::repeat_byte(7))),
            gas_used: Some(1),
            gas: None,
            block: Some(1),
            decoded_events: vec![],
            error: None,
            notes: None,
            core_order: None,
            core_transfer: None,
        };
        (CallSpec::Bridge { order }, ExecOutcome::Executed(result))
    }

    /// A fork run writes only to the rehearsal ledger and closes its row there; the live ledger sees nothing.
    #[tokio::test]
    async fn a_fork_run_never_touches_the_live_ledger() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let live = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        assert!(!live.rehearsal.shares(&live.indexer));
        let fork = live.for_run(crate::writes::RunOn::Fork).unwrap();
        let (call, out) = bridge_success("rehearse-1");
        let core = ExecuteArgsCore {
            sim_receipt: "sim1".into(),
            idempotency_key: "rehearse-1".into(),
            initiator: "agent".into(),
            target: ExecTarget::Dev,
        };
        record_operation_outcome(&fork, "demo", &core, &call, Ok(&out));
        close_rehearsal_row(&fork, &live, "rehearse-1");
        let l = live.indexer.lock().unwrap();
        assert!(
            l.get_operation("rehearse-1").unwrap().is_none(),
            "no live op row"
        );
        assert!(
            l.events_between("demo", 0, u64::MAX, 100)
                .unwrap()
                .is_empty(),
            "no live events"
        );
        // Attempt history and holds stay out of the live ledger too.
        assert!(
            l.attempts("rehearse-1").unwrap().is_empty(),
            "no live attempts"
        );
        assert!(
            l.all_policy_reservations().unwrap().is_empty(),
            "no live holds"
        );
        drop(l);
        assert!(
            !live
                .rehearsal
                .open()
                .unwrap()
                .lock()
                .unwrap()
                .attempts("rehearse-1")
                .unwrap()
                .is_empty(),
            "the attempt went to the practice ledger"
        );
        let r = live
            .rehearsal
            .open()
            .unwrap()
            .lock()
            .unwrap()
            .get_operation("rehearse-1")
            .unwrap()
            .unwrap();
        assert_eq!(r.status, crate::reliability::status::DEV_COMPLETED);
        assert_eq!(
            r.reason.as_deref(),
            Some(crate::writes::run_on::PRACTICE_RUN_LINE)
        );
    }

    /// A fork result can never stand in for a later live run with the same key.
    #[tokio::test]
    async fn the_same_key_on_fork_then_live_is_not_a_duplicate() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let live = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        live.rehearsal
            .open()
            .unwrap()
            .lock()
            .unwrap()
            .insert_execution(&crate::indexer::ExecutionRow {
                idempotency_key: "k1".into(),
                machine: "demo".into(),
                initiator: "agent".into(),
                sim_receipt_id: "sim".into(),
                tx_hash: None,
                status: "success".into(),
                gas_used: None,
                block: None,
                decoded_events_json: "[]".into(),
                result_json: "{}".into(),
                ts_unix: 1,
                policy_json: None,
            })
            .unwrap();
        let on_live = live.for_run(crate::writes::RunOn::Live).unwrap();
        assert!(
            on_live
                .indexer
                .lock()
                .unwrap()
                .get_execution("k1")
                .unwrap()
                .is_none()
        );
        let on_fork = live.for_run(crate::writes::RunOn::Fork).unwrap();
        assert!(
            on_fork
                .indexer
                .lock()
                .unwrap()
                .get_execution("k1")
                .unwrap()
                .is_some()
        );
    }

    /// A fork run's policy sees the live snapshot it starts from (seeded once).
    #[tokio::test]
    async fn a_fork_run_starts_from_the_live_snapshot() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let live = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let row = crate::indexer::SnapshotRow {
            machine: "demo".into(),
            block: 9,
            ts_unix: 9,
            nav: "100".into(),
            nav_currency: "USDC".into(),
            positions_json: "[]".into(),
            balances_json: "[]".into(),
            guardrails_json: "{}".into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        };
        live.indexer.lock().unwrap().insert_snapshot(&row).unwrap();
        let fork = live.for_run(crate::writes::RunOn::Fork).unwrap();
        assert_eq!(
            fork.indexer
                .lock()
                .unwrap()
                .latest_snapshot("demo")
                .unwrap()
                .unwrap()
                .block,
            9
        );
        // A seed copy (still exactly a live reading) follows a newer live reading; a practice-written
        // reading would be kept (`rehearsal_seed_tests`).
        let mut newer = row.clone();
        newer.block = 10;
        live.indexer
            .lock()
            .unwrap()
            .insert_snapshot(&newer)
            .unwrap();
        let again = live.for_run(crate::writes::RunOn::Fork).unwrap();
        assert_eq!(
            again
                .indexer
                .lock()
                .unwrap()
                .latest_snapshot("demo")
                .unwrap()
                .unwrap()
                .block,
            10
        );
    }

    /// A replay says where the original ran, read from its ledger row, never from the target the replay asked for.
    #[tokio::test]
    async fn a_replay_reports_where_the_original_ran() {
        use crate::writes::RunOn;
        let exec = |key: &str, result_json: &str| crate::indexer::ExecutionRow {
            idempotency_key: key.into(),
            machine: "demo".into(),
            initiator: "agent".into(),
            sim_receipt_id: "sim".into(),
            tx_hash: None,
            status: "success".into(),
            gas_used: None,
            block: None,
            decoded_events_json: "[]".into(),
            result_json: result_json.into(),
            ts_unix: 1,
            policy_json: None,
        };
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        // One store for both (a harness): the row's own record decides.
        let mut shared = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        shared.rehearsal = shared.indexer.clone().into();
        {
            let l = shared.indexer.lock().unwrap();
            l.insert_execution(&exec("ran-live", r#"{"target":"mainnet"}"#))
                .unwrap();
            l.insert_execution(&exec("ran-fork", r#"{"target":"dev"}"#))
                .unwrap();
        }
        assert_eq!(replay_ran_on(&shared, RunOn::Fork, "ran-live"), RunOn::Live);
        assert_eq!(replay_ran_on(&shared, RunOn::Live, "ran-fork"), RunOn::Fork);
        // Separate ledgers: an unmarked row ran where its ledger says.
        let split = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        split
            .rehearsal
            .open()
            .unwrap()
            .lock()
            .unwrap()
            .insert_execution(&exec("old-fork", "{}"))
            .unwrap();
        split
            .indexer
            .lock()
            .unwrap()
            .insert_execution(&exec("old-live", "{}"))
            .unwrap();
        assert_eq!(replay_ran_on(&split, RunOn::Fork, "old-fork"), RunOn::Fork);
        assert_eq!(replay_ran_on(&split, RunOn::Live, "old-live"), RunOn::Live);
    }

    /// The pipeline refuses fork execution outside --dev before any work.
    #[tokio::test]
    async fn fork_execution_is_refused_outside_developer_mode() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        assert!(!s.mcp.dev_mode);
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let (call, _) = bridge_success("refuse-1");
        let core = ExecuteArgsCore {
            sim_receipt: "sim1".into(),
            idempotency_key: "refuse-1".into(),
            initiator: "agent".into(),
            target: ExecTarget::Dev,
        };
        let err = execute_with_policy(
            &ctx,
            "demo",
            &call,
            core,
            &crate::writes::timings::StallMarker::new(),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("developer mode"), "{err}");
        assert!(
            ctx.indexer
                .lock()
                .unwrap()
                .get_operation("refuse-1")
                .unwrap()
                .is_none()
        );
    }

    fn dev_mode_settings() -> crate::settings::Settings {
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        s.mcp.dev_mode = true;
        // Its own state dir: a run that takes `<state>/policy.lock` must not fall back to the
        // process-global `$HOME/.orbit`.
        s.state_dir = Some(tempfile::tempdir().unwrap().keep());
        s
    }

    /// The practice ledger is opened by the first practice run, never at boot and never by a live run.
    #[tokio::test]
    async fn the_practice_ledger_opens_on_the_first_practice_run_only() {
        use crate::writes::RunOn;
        let s = dev_mode_settings();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rehearsals.db");
        let mut live = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        live.rehearsal = RehearsalLedger::lazy(path.clone());
        live.for_run(RunOn::Live).unwrap();
        assert!(!path.exists(), "a live run never creates it");
        live.for_run(RunOn::Fork).unwrap();
        assert!(path.exists());
    }

    /// A practice ledger that cannot be opened refuses practice runs only; live runs (exits
    /// included) go on.
    #[tokio::test]
    async fn an_unopenable_practice_ledger_refuses_only_practice_runs() {
        use crate::writes::RunOn;
        let s = dev_mode_settings();
        let dir = tempfile::tempdir().unwrap();
        // A directory where the database file belongs: it cannot be opened.
        let path = dir.path().join("rehearsals.db");
        std::fs::create_dir(&path).unwrap();
        let mut live = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        live.rehearsal = RehearsalLedger::lazy(path);
        assert!(live.for_run(RunOn::Live).is_ok());
        let err = live.for_run(RunOn::Fork).err().unwrap().to_string();
        assert!(err.contains("Practice runs are unavailable"), "{err}");
        assert!(err.contains("Nothing was sent"), "{err}");
        let (call, _) = bridge_success("no-ledger-1");
        let core = ExecuteArgsCore {
            sim_receipt: "sim1".into(),
            idempotency_key: "no-ledger-1".into(),
            initiator: "agent".into(),
            target: ExecTarget::Dev,
        };
        let err = execute_with_policy(
            &live,
            "demo",
            &call,
            core,
            &crate::writes::timings::StallMarker::new(),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("Practice runs are unavailable"), "{err}");
        assert!(
            live.indexer
                .lock()
                .unwrap()
                .get_operation("no-ledger-1")
                .unwrap()
                .is_none()
        );
    }

    /// The choke point itself: a dev-mode fork execute through `execute_with_policy` writes its row
    /// to the practice ledger and nothing to the live one.
    #[tokio::test]
    async fn a_dev_mode_fork_execute_writes_only_the_practice_ledger() {
        let s = dev_mode_settings();
        let live = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        assert!(
            live.rehearsal.opened().is_none(),
            "lazy until a practice run"
        );
        let (call, _) = bridge_success("fork-exec-1");
        let core = ExecuteArgsCore {
            sim_receipt: "sim1".into(),
            idempotency_key: "fork-exec-1".into(),
            initiator: "agent".into(),
            target: ExecTarget::Dev,
        };
        let res = execute_with_policy(
            &live,
            "demo",
            &call,
            core,
            &crate::writes::timings::StallMarker::new(),
        )
        .await;
        assert!(res.is_err(), "offline: nothing can be sent");
        assert!(
            live.indexer
                .lock()
                .unwrap()
                .get_operation("fork-exec-1")
                .unwrap()
                .is_none(),
            "no live row"
        );
        let practice = live.rehearsal.opened().expect("the practice run opened it");
        let row = practice
            .lock()
            .unwrap()
            .get_operation("fork-exec-1")
            .unwrap()
            .expect("a practice row");
        assert_eq!(row.status, crate::reliability::status::DEV_COMPLETED);
    }

    /// Simulate half: a fork simulation reads the practice ledger (seeded from live) and writes nothing live.
    #[tokio::test]
    async fn a_dev_mode_fork_simulation_reads_the_practice_ledger() {
        let s = dev_mode_settings();
        let live = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let snap = crate::indexer::SnapshotRow {
            machine: "demo".into(),
            block: 9,
            ts_unix: 9,
            nav: "100".into(),
            nav_currency: "USDC".into(),
            positions_json: "[]".into(),
            balances_json: "[]".into(),
            guardrails_json: "{}".into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        };
        live.indexer.lock().unwrap().insert_snapshot(&snap).unwrap();
        let (call, _) = bridge_success("fork-sim-1");
        let _ = simulate_with_policy(
            &live,
            "demo",
            &call,
            None,
            Address::ZERO,
            ExecTarget::Dev,
            &crate::writes::timings::StallMarker::new(),
        )
        .await;
        let practice = live.rehearsal.opened().expect("the practice run opened it");
        assert_eq!(
            practice
                .lock()
                .unwrap()
                .latest_snapshot("demo")
                .unwrap()
                .map(|r| r.block),
            Some(9)
        );
    }

    /// Review half: approving a review recorded for a practice run (developer mode) executes
    /// against the practice ledger, never live.
    #[tokio::test]
    async fn a_dev_mode_practice_review_runs_against_the_practice_ledger() {
        let s = dev_mode_settings();
        let live = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let (call, _) = bridge_success("pc_fork");
        live.indexer
            .lock()
            .unwrap()
            .insert_pending(&crate::indexer::PendingConfirmation {
                id: "pc_fork".into(),
                machine: "demo".into(),
                call_spec_json: serde_json::to_string(&call).unwrap(),
                summary_json: "{}".into(),
                sim_json: "{}".into(),
                reason: "r".into(),
                initiator: "agent".into(),
                created_unix: 1,
                expires_unix: 99_999_999_999,
                status: "pending".into(),
                result_json: None,
                mode: "explicit_approval".into(),
                resolve_after: None,
                target: "dev".into(),
            })
            .unwrap();
        let res = run_confirmed(&live, "pc_fork", &ReviewResolution::veto_elapsed()).await;
        assert!(res.is_err(), "offline: nothing can be sent");
        assert!(
            live.rehearsal.opened().is_some(),
            "ran on the practice ledger"
        );
        assert!(
            live.indexer
                .lock()
                .unwrap()
                .get_operation("pc_fork")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn ready_to_execute_is_true_only_when_execute_would_proceed() {
        use serde_json::json;
        assert!(!readiness(false, Some(&json!({"verdict": "sim_failed"})), None).0);
        assert!(readiness(true, Some(&json!({"verdict": "allow"})), None).0);
        let (ready, next) = readiness(
            true,
            Some(&json!({"verdict": "needs_review", "mode": "veto_window"})),
            None,
        );
        assert!(ready, "a review is queued on execute, not blocked");
        assert!(next.contains("owner"), "{next}");
        assert!(!readiness(true, Some(&json!({"verdict": "deny", "rule": "x"})), None).0);
        assert!(
            !readiness(
                true,
                Some(&json!({"error": "policy_evaluation_failed"})),
                None
            )
            .0
        );
        assert!(!readiness(true, Some(&json!({"error": "mandate_required"})), None).0);
        assert!(
            !readiness(true, None, None).0,
            "no policy answer is not a go"
        );
        for (_, n) in [
            readiness(true, Some(&json!({"verdict": "allow"})), None),
            readiness(false, None, None),
        ] {
            assert!(!n.contains("0x") && !n.contains("http"), "{n}");
        }
    }

    /// execute_action's preflight gate refuses a call with a missing setup step whatever the
    /// verdict, so the simulation must not say ready, and `next` names the step to do, never a way around it.
    #[test]
    fn a_setup_gap_the_gate_will_block_is_not_ready() {
        use serde_json::json;
        let step = "In the Safe app: approve the bridge route";
        for verdict in ["allow", "needs_review"] {
            let (ready, next) = readiness(
                true,
                Some(&json!({"verdict": verdict, "setup_gaps": {
                    "gate_will_block": true, "instructions": [step]}})),
                None,
            );
            assert!(!ready, "{verdict}");
            assert!(next.contains(step), "{next}");
            let lower = next.to_lowercase();
            for bypass in ["skip", "bypass", "ignore", "override"] {
                assert!(!lower.contains(bypass), "{next}");
            }
        }
        let (ready, next) = readiness(
            true,
            Some(
                &json!({"verdict": "allow", "setup_gaps": {"gate_will_block": true, "instructions": []}}),
            ),
            None,
        );
        assert!(!ready);
        assert!(next.contains("setup_gaps"), "{next}");
        // A gap the gate does not block on (a dormant lane) leaves it ready.
        assert!(
            readiness(
                true,
                Some(&json!({"verdict": "allow", "setup_gaps": {"gate_will_block": false}})),
                None
            )
            .0
        );
    }

    fn missing_check(requirement: &str, params: serde_json::Value) -> crate::setup::Check {
        crate::setup::Check {
            requirement: requirement.into(),
            status: crate::setup::CheckStatus::Missing,
            detail: "d".into(),
            fix: Some(crate::setup::Fix {
                owner: crate::setup::Fixer::SafeOwner,
                action: format!("register {requirement}"),
                params,
                where_: "Safe app".into(),
            }),
            out_of_scope: None,
        }
    }

    /// `gate_will_block` and the steps it names come from the gate's blocking checks only. A stale
    /// price route is loud, never blocking: an exit through it stays ready.
    #[test]
    fn a_stale_route_exit_stays_ready() {
        use serde_json::json;
        let stale = missing_check(
            "feed_route:stale",
            json!({ crate::setup::STALE_ROUTE_KEY: true }),
        );
        let gaps = setup_gaps_value(&[&stale], &[]).expect("reported");
        assert_eq!(gaps["gate_will_block"], json!(false));
        assert_eq!(gaps["instructions"], json!([]));
        assert_eq!(gaps["checks"].as_array().unwrap().len(), 1, "still shown");
        let policy = json!({"verdict": "allow", "setup_gaps": gaps});
        assert!(
            readiness(true, Some(&policy), None).0,
            "exits are never blocked"
        );

        let blocking = missing_check("bridge_route:1", json!({}));
        let gaps = setup_gaps_value(&[&stale, &blocking], &[]).unwrap();
        assert_eq!(gaps["gate_will_block"], json!(true));
        assert_eq!(gaps["instructions"].as_array().unwrap().len(), 1);
        assert!(
            gaps["instructions"][0]
                .as_str()
                .unwrap()
                .contains("bridge_route:1")
        );
    }

    /// Refusals made outside the policy block and the setup checks, now or at approval, make the
    /// simulation not ready, with a plain next step. For `needs_review`, a pause or a test key does
    /// not stop the review from being queued, but the approval would be refused, so readiness is
    /// deliberately stricter than the queue.
    #[test]
    fn every_execute_refusal_known_at_simulate_time_is_not_ready() {
        use crate::writes::execute::ExecuteBlocker as B;
        use serde_json::json;
        for b in [
            B::DevSigner,
            B::Paused,
            B::PauseUnknown,
            B::DevEndpoint,
            B::DevContaminatedFork,
            B::UnsupportedBridge,
        ] {
            for verdict in ["allow", "needs_review"] {
                let (ready, next) = readiness(true, Some(&json!({ "verdict": verdict })), Some(b));
                assert!(!ready, "{b:?}");
                assert_eq!(next, b.next());
            }
            let lower = b.next().to_lowercase();
            for jargon in [
                "`", "0x", "http", "mcp", "rpc", "dev_", "tenderly", "anvil", "mainnet",
            ] {
                assert!(!lower.contains(jargon), "{b:?}: {jargon}");
            }
        }
        assert!(readiness(true, Some(&json!({"verdict": "allow"})), None).0);
    }

    /// The mainnet half is `authorize_mainnet` itself (the mandate is the policy block's to
    /// report): readiness and execute cannot drift.
    #[test]
    fn the_mainnet_blocker_is_the_execute_check() {
        use crate::writes::execute::{ExecuteBlocker as B, authorize_mainnet, mainnet_blocker};
        for non_dev in [true, false] {
            for paused in [Ok(true), Ok(false), Err(())] {
                let got = mainnet_blocker(non_dev, paused);
                let execute_refuses = match paused {
                    Ok(p) => authorize_mainnet(non_dev, true, p, "m").is_err(),
                    Err(()) => true, // execute's own read fails: it refuses
                };
                assert_eq!(got.is_some(), execute_refuses, "{non_dev} {paused:?}");
                let want = match (non_dev, paused) {
                    (false, _) => Some(B::DevSigner),
                    (true, Ok(true)) => Some(B::Paused),
                    (true, Err(())) => Some(B::PauseUnknown),
                    (true, Ok(false)) => None,
                };
                assert_eq!(got, want);
            }
        }
    }

    #[test]
    fn a_dev_touched_chain_blocks_live_actions() {
        use crate::writes::execute::{ExecuteBlocker as B, dev_contamination};
        assert_eq!(dev_contamination(false, 0), None);
        assert_eq!(dev_contamination(true, 0), Some(B::DevEndpoint));
        assert_eq!(dev_contamination(true, 3), Some(B::DevEndpoint));
        assert_eq!(dev_contamination(false, 1), Some(B::DevContaminatedFork));
    }

    /// A ledger row for `key`, as the send writes it.
    fn ledger_row(
        key: &str,
        machine: &str,
        ran_on: crate::writes::RunOn,
        digest: Option<&str>,
    ) -> crate::indexer::ExecutionRow {
        let mut stored = serde_json::json!({
            "idempotency_key": key, "duplicate": false, "status": "success",
            "tx_hash": "0xabc", "gas_used": 1, "block": 2, "decoded_events": [],
        });
        crate::writes::run_on::stamp(&mut stored, ran_on);
        if let Some(d) = digest {
            stored["request_digest"] = serde_json::json!(d);
        }
        crate::indexer::ExecutionRow {
            idempotency_key: key.into(),
            machine: machine.into(),
            initiator: "agent".into(),
            sim_receipt_id: "gone".into(),
            tx_hash: Some("0xabc".into()),
            status: "success".into(),
            gas_used: Some(1),
            block: Some(2),
            decoded_events_json: "[]".into(),
            result_json: stored.to_string(),
            ts_unix: 100,
            policy_json: None,
        }
    }

    /// A context that reaches the receipt gate (the machine exists and an operator is set), so a
    /// test can tell "original result" from "simulation required".
    async fn receipt_gate_ctx(dir: &std::path::Path) -> PipelineCtx {
        let service = crate::tools::tests::offline_service(dir).await;
        let mut ctx = service.pipeline();
        ctx.operator = Some(alloy::primitives::Address::repeat_byte(5));
        ctx
    }

    fn raw_call(data: &str) -> CallSpec {
        CallSpec::Raw {
            to: "0x1111111111111111111111111111111111111111".into(),
            data: data.into(),
            value: None,
        }
    }

    fn live_core(key: &str) -> ExecuteArgsCore {
        ExecuteArgsCore {
            sim_receipt: "expired-receipt".into(),
            idempotency_key: key.into(),
            initiator: "agent".into(),
            target: ExecTarget::Mainnet,
        }
    }

    /// The same key after the simulation receipt is gone returns the original result, not
    /// "simulation required"; no side effect ran first; a swap whose quote id has expired is
    /// answered the same way.
    #[tokio::test]
    async fn a_retry_with_the_same_key_returns_the_original_after_the_receipt_expired() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = receipt_gate_ctx(dir.path()).await;
        // Control: a fresh key still needs a simulation first.
        let fresh = execute_with_policy(
            &ctx,
            "demo",
            &raw_call("0xdeadbeef"),
            live_core("fresh"),
            &crate::writes::timings::StallMarker::new(),
        )
        .await
        .unwrap_err();
        assert!(matches!(fresh, Error::SimulationRequired), "{fresh}");
        let call = raw_call("0xdeadbeef");
        let digest = request_digest(&call);
        ctx.indexer
            .lock()
            .unwrap()
            .insert_execution(&ledger_row(
                "paid",
                "demo",
                crate::writes::RunOn::Live,
                Some(&digest),
            ))
            .unwrap();
        let stall = crate::writes::timings::StallMarker::new();
        let out = execute_with_policy(&ctx, "demo", &call, live_core("paid"), &stall)
            .await
            .expect("the original result");
        let ExecOutcome::Executed(r) = out else {
            panic!("{out:?}")
        };
        assert!(r.duplicate);
        assert_eq!(r.tx_hash.as_deref(), Some("0xabc"));
        // The replay wrote no ledger row (its early return sits above the budget lock).
        assert!(
            ctx.indexer
                .lock()
                .unwrap()
                .get_operation("paid")
                .unwrap()
                .is_none()
        );

        // A transfer an earlier Orbit sent through Across: answered, though a new one is refused.
        let (sent, _) = bridge_success("sent-across");
        ctx.indexer
            .lock()
            .unwrap()
            .insert_execution(&ledger_row(
                "sent-across",
                "demo",
                crate::writes::RunOn::Live,
                Some(&request_digest(&sent)),
            ))
            .unwrap();
        let ExecOutcome::Executed(r) =
            execute_with_policy(&ctx, "demo", &sent, live_core("sent-across"), &stall)
                .await
                .expect("the transfer's original result")
        else {
            panic!()
        };
        assert!(r.duplicate);

        // A swap by an expired quote id: resolve_call would error first.
        let swap = CallSpec::Swap {
            quote_id: Some("expired-quote".into()),
            order: None,
        };
        ctx.indexer
            .lock()
            .unwrap()
            .insert_execution(&ledger_row(
                "swapped",
                "demo",
                crate::writes::RunOn::Live,
                Some(&request_digest(&swap)),
            ))
            .unwrap();
        let ExecOutcome::Executed(r) =
            execute_with_policy(&ctx, "demo", &swap, live_core("swapped"), &stall)
                .await
                .expect("the swap's original result")
        else {
            panic!()
        };
        assert!(r.duplicate);
    }

    /// A key reused for a different action is refused, never answered with the earlier result; an
    /// older row without a recorded request is still answered.
    #[tokio::test]
    async fn a_key_reused_for_a_different_action_is_refused() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let a = raw_call("0xaaaaaaaa");
        let b = raw_call("0xbbbbbbbb");
        {
            let l = ctx.indexer.lock().unwrap();
            l.insert_execution(&ledger_row(
                "k",
                "demo",
                crate::writes::RunOn::Live,
                Some(&request_digest(&a)),
            ))
            .unwrap();
            l.insert_execution(&ledger_row("old", "demo", crate::writes::RunOn::Live, None))
                .unwrap();
            l.insert_execution(&ledger_row(
                "other-safe",
                "elsewhere",
                crate::writes::RunOn::Live,
                None,
            ))
            .unwrap();
        }
        let stall = crate::writes::timings::StallMarker::new();
        let e = execute_with_policy(&ctx, "demo", &b, live_core("k"), &stall)
            .await
            .unwrap_err();
        assert!(e.to_string().contains("different action"), "{e}");
        // Coded as the caller's input, never as Orbit's config.
        let data = crate::tools::write_tools::map_exec_error_payload(e)
            .data
            .unwrap();
        assert_eq!(data["code"], "idempotency_key_reused");
        assert_eq!(data["retry"], false);
        let e = execute_with_policy(&ctx, "demo", &a, live_core("other-safe"), &stall)
            .await
            .unwrap_err();
        assert!(e.to_string().contains("different action"), "{e}");
        assert!(
            execute_with_policy(&ctx, "demo", &a, live_core("old"), &stall)
                .await
                .is_ok()
        );
        assert!(
            execute_with_policy(&ctx, "demo", &a, live_core("k"), &stall)
                .await
                .is_ok()
        );
    }

    /// A practice result never answers a live retry (or the reverse), even where both runs would share one ledger.
    #[tokio::test]
    async fn a_practice_result_never_answers_a_live_retry() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let call = raw_call("0xdeadbeef");
        let digest = request_digest(&call);
        {
            let l = ctx.indexer.lock().unwrap();
            l.insert_execution(&ledger_row(
                "dev-k",
                "demo",
                crate::writes::RunOn::Fork,
                Some(&digest),
            ))
            .unwrap();
            l.insert_execution(&ledger_row(
                "live-k",
                "demo",
                crate::writes::RunOn::Live,
                Some(&digest),
            ))
            .unwrap();
        }
        let live = live_core("dev-k");
        assert!(earlier_answer(&ctx, "demo", &live, &digest).is_err());
        let dev = ExecuteArgsCore {
            target: ExecTarget::Dev,
            ..live_core("live-k")
        };
        assert!(earlier_answer(&ctx, "demo", &dev, &digest).is_err());
        // The separate-ledger case: a live context does not see the practice row at all.
        let rehearsal = ctx.rehearsal.open().unwrap();
        if !Arc::ptr_eq(&rehearsal, &ctx.indexer) {
            rehearsal
                .lock()
                .unwrap()
                .insert_execution(&ledger_row(
                    "only-dev",
                    "demo",
                    crate::writes::RunOn::Fork,
                    Some(&digest),
                ))
                .unwrap();
            assert!(
                earlier_answer(&ctx, "demo", &live_core("only-dev"), &digest)
                    .unwrap()
                    .is_none()
            );
        }
    }

    /// A send that may be in flight answers with the in-flight refusal, not "simulation required",
    /// so the host does not start a second attempt.
    #[tokio::test]
    async fn an_in_flight_send_is_named_before_the_receipt_gate() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = receipt_gate_ctx(dir.path()).await;
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: "flying".into(),
                machine: "demo".into(),
                kind: "manage_position".into(),
                status: crate::reliability::status::SEND_UNCONFIRMED.into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: None,
                detail_json: "{}".into(),
                created_unix: 1,
                updated_unix: 1,
            })
            .unwrap();
        let stall = crate::writes::timings::StallMarker::new();
        let e = execute_with_policy(
            &ctx,
            "demo",
            &raw_call("0xdeadbeef"),
            live_core("flying"),
            &stall,
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("UNRESOLVED"), "{e}");
        assert!(!e.to_string().to_lowercase().contains("simulat"), "{e}");
    }

    /// The simulate-time predicate on a real (offline) context: a raw send to a bridge Orbit cannot
    /// track is blocked for both targets; a live action carries the mainnet half; a practice action does not.
    #[tokio::test]
    async fn the_execute_blocker_reads_the_same_facts_as_execute() {
        use crate::writes::execute::{ExecuteBlocker as B, mainnet_blocker};
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let cfg = s.machines["demo"].clone();
        let lib_owned = crate::setup::requirements::tests_support::base_lib().await;
        let lib = &lib_owned;
        let built_of = |c: &CallSpec| crate::writes::build::build_call(&cfg, lib, c).unwrap();
        let order = crate::chain::module::IMakinaXModule::BridgeOrder {
            bridgeId: crate::bridges::BridgeKind::CctpV2.id(),
            destinationChainId: alloy::primitives::U256::from(1u64),
            recipient: cfg.safe,
            inputToken: alloy::primitives::Address::repeat_byte(6),
            inputAmount: alloy::primitives::U256::from(1u64),
            minOutputAmount: alloy::primitives::U256::from(1u64),
            extraData: Default::default(),
        };
        let data = alloy::sol_types::SolCall::abi_encode(
            &crate::chain::module::IMakinaXModule::sendOutBridgeTransferCall { order },
        );
        let bridge = CallSpec::Raw {
            to: format!("{:?}", cfg.module),
            data: format!("0x{}", alloy::primitives::hex::encode(data)),
            value: None,
        };
        for target in [ExecTarget::Dev, ExecTarget::Mainnet] {
            assert_eq!(
                execute_blocker(
                    &ctx,
                    "demo",
                    &cfg,
                    lib,
                    &built_of(&bridge),
                    &bridge,
                    target,
                    false
                ),
                Some(B::UnsupportedBridge)
            );
        }
        let plain = CallSpec::Raw {
            to: format!("{:?}", cfg.module),
            data: "0xdeadbeef".into(),
            value: None,
        };
        assert_eq!(
            execute_blocker(
                &ctx,
                "demo",
                &cfg,
                lib,
                &built_of(&plain),
                &plain,
                ExecTarget::Dev,
                false
            ),
            None
        );
        let non_dev = crate::chain::signer::is_non_dev_signer(&s.signer);
        assert_eq!(
            execute_blocker(
                &ctx,
                "demo",
                &cfg,
                lib,
                &built_of(&plain),
                &plain,
                ExecTarget::Mainnet,
                false
            ),
            mainnet_blocker(non_dev, Ok(s.mcp.execution_paused))
        );
    }
}

/// The first G1 evaluation must not deadlock the fleet.
///
/// The docs-gather loop in `evaluate_global_for` must not hold the indexer's `std::sync::Mutex`
/// guard across `doc_from_snapshot`, which locks the same mutex on the same thread. The mutex is
/// not reentrant, and `clippy::await_holding_lock` does not catch it (no `.await` is involved),
/// so the class has its own guard below.
#[cfg(test)]
mod rehearsal_seed_tests {
    use std::sync::{Arc, Mutex};

    fn row(machine: &str, block: u64, nav: &str) -> crate::indexer::SnapshotRow {
        crate::indexer::SnapshotRow {
            machine: machine.into(),
            block,
            ts_unix: 1_000 + block as i64,
            nav: nav.into(),
            nav_currency: "USDC".into(),
            nav_decimals: Some(6),
            positions_json: "[]".into(),
            balances_json: "[]".into(),
            guardrails_json: "{}".into(),
            warnings_json: "[]".into(),
        }
    }

    /// Another Safe's stale practice copy (0 before it was funded) is replaced by the newer live
    /// reading; a newer practice reading is kept; a Safe the ledger never saw is seeded.
    #[test]
    fn the_newest_reading_of_every_safe_wins() {
        let dir = tempfile::tempdir().unwrap();
        let open = |n: &str| {
            Arc::new(Mutex::new(
                crate::indexer::IndexerStore::open(&dir.path().join(n)).unwrap(),
            ))
        };
        let (live, practice) = (open("live.db"), open("practice.db"));
        let put = |store: &Arc<Mutex<crate::indexer::IndexerStore>>, r| {
            store.lock().unwrap().insert_snapshot(&r).unwrap()
        };
        // base-safe: the practice copy is the old live reading (a seed).
        put(&live, row("base-safe", 100, "0"));
        put(&live, row("base-safe", 200, "5000"));
        put(&practice, row("base-safe", 100, "0"));
        // main-safe: a practice run wrote its own reading; live is newer.
        put(&live, row("main-safe", 80, "0"));
        put(&practice, row("main-safe", 60, "3"));
        put(&live, row("new-safe", 10, "7"));
        let machines = ["base-safe", "main-safe", "new-safe"].map(String::from);
        super::seed_rehearsal(&live, &practice, machines.iter());
        let nav = |m: &str| {
            practice
                .lock()
                .unwrap()
                .latest_snapshot(m)
                .unwrap()
                .unwrap()
                .nav
        };
        assert_eq!(
            nav("base-safe"),
            "5000",
            "a seed copy is refreshed by a newer live reading"
        );
        assert_eq!(
            nav("main-safe"),
            "3",
            "a practice-written reading is never overwritten"
        );
        assert_eq!(nav("new-safe"), "7", "an unseen Safe is seeded");
    }

    /// Thinning (here `days: 0`) deletes the live reading a practice seed was copied from; the seed
    /// is still recognised and refreshed.
    #[test]
    fn a_seed_is_refreshed_after_the_live_history_was_thinned() {
        const DAY: u64 = 86_400;
        let dir = tempfile::tempdir().unwrap();
        let open = |n: &str| {
            Arc::new(Mutex::new(
                crate::indexer::IndexerStore::open(&dir.path().join(n)).unwrap(),
            ))
        };
        let nav = |store: &Arc<Mutex<crate::indexer::IndexerStore>>| {
            store
                .lock()
                .unwrap()
                .latest_snapshot("base-safe")
                .unwrap()
                .unwrap()
                .nav
        };
        let machines = ["base-safe".to_string()];
        // Marked seed: seeded from a mid-day reading, which thinning removes.
        let (live, practice) = (open("live.db"), open("practice.db"));
        live.lock()
            .unwrap()
            .insert_snapshot(&row("base-safe", 10 * DAY + 100, "1"))
            .unwrap();
        super::seed_rehearsal(&live, &practice, machines.iter());
        assert_eq!(nav(&practice), "1");
        live.lock()
            .unwrap()
            .insert_snapshot(&row("base-safe", 10 * DAY + 200, "2"))
            .unwrap();
        live.lock()
            .unwrap()
            .thin_snapshots("base-safe", i64::MAX, DAY as i64)
            .unwrap();
        let seed_ts = 1_000 + (10 * DAY + 100) as i64;
        assert!(
            live.lock()
                .unwrap()
                .snapshots_between("base-safe", seed_ts, seed_ts)
                .unwrap()
                .is_empty()
        );
        super::seed_rehearsal(&live, &practice, machines.iter());
        assert_eq!(nav(&practice), "2", "the marked seed is refreshed");
        // A seed from before marks is recognised by its live twin, and marked then, so a later
        // thinning (days 0) doesn't hide it.
        let (live, practice) = (open("live2.db"), open("practice2.db"));
        practice
            .lock()
            .unwrap()
            .insert_snapshot(&row("base-safe", 10 * DAY + 100, "1"))
            .unwrap();
        live.lock()
            .unwrap()
            .insert_snapshot(&row("base-safe", 10 * DAY + 100, "1"))
            .unwrap();
        super::seed_rehearsal(&live, &practice, machines.iter());
        live.lock()
            .unwrap()
            .insert_snapshot(&row("base-safe", 10 * DAY + 200, "2"))
            .unwrap();
        live.lock()
            .unwrap()
            .thin_snapshots("base-safe", i64::MAX, DAY as i64)
            .unwrap();
        super::seed_rehearsal(&live, &practice, machines.iter());
        assert_eq!(
            nav(&practice),
            "2",
            "an unmarked seed is marked, then refreshed"
        );
        // A practice-written reading on top is never overwritten.
        practice
            .lock()
            .unwrap()
            .insert_snapshot(&row("base-safe", 10 * DAY + 300, "9"))
            .unwrap();
        live.lock()
            .unwrap()
            .insert_snapshot(&row("base-safe", 10 * DAY + 400, "3"))
            .unwrap();
        super::seed_rehearsal(&live, &practice, machines.iter());
        assert_eq!(nav(&practice), "9");
    }

    /// A seed from before marks is marked at startup while its live twin exists, so the first
    /// thinning never hides it.
    #[test]
    fn a_legacy_seed_is_marked_at_startup_before_thinning() {
        const DAY: u64 = 86_400;
        let dir = tempfile::tempdir().unwrap();
        let live_db = dir.path().join("positions.db");
        let live = Arc::new(Mutex::new(
            crate::indexer::IndexerStore::open(&live_db).unwrap(),
        ));
        let practice_db = crate::indexer::separate_rehearsal_db_path(&live_db).unwrap();
        {
            let practice = crate::indexer::IndexerStore::open(&practice_db).unwrap();
            practice
                .insert_snapshot(&row("base-safe", 10 * DAY + 100, "1"))
                .unwrap();
        }
        live.lock()
            .unwrap()
            .insert_snapshot(&row("base-safe", 10 * DAY + 100, "1"))
            .unwrap();
        super::mark_legacy_rehearsal_seeds(&live, &live_db, ["base-safe".to_string()].into_iter());
        // Thinning (days 0) removes the twin; the marked seed still refreshes.
        live.lock()
            .unwrap()
            .insert_snapshot(&row("base-safe", 10 * DAY + 200, "2"))
            .unwrap();
        live.lock()
            .unwrap()
            .thin_snapshots("base-safe", i64::MAX, DAY as i64)
            .unwrap();
        let practice = Arc::new(Mutex::new(
            crate::indexer::IndexerStore::open(&practice_db).unwrap(),
        ));
        super::seed_rehearsal(&live, &practice, ["base-safe".to_string()].iter());
        assert_eq!(
            practice
                .lock()
                .unwrap()
                .latest_snapshot("base-safe")
                .unwrap()
                .unwrap()
                .nav,
            "2"
        );
    }
}

#[cfg(test)]
mod store_reentrancy_tests {
    use std::sync::{Arc, Mutex};

    fn store_with_snapshot(dir: &std::path::Path) -> Arc<Mutex<crate::indexer::IndexerStore>> {
        let store = crate::indexer::IndexerStore::open(&dir.join("t.db")).unwrap();
        store
            .insert_snapshot(&crate::indexer::SnapshotRow {
                machine: "base_safe".into(),
                block: 100,
                ts_unix: chrono::Utc::now().timestamp(),
                nav: "1000".into(),
                nav_currency: "USDC".into(),
                nav_decimals: Some(6),
                positions_json: "[]".into(),
                balances_json: "[]".into(),
                guardrails_json: "{}".into(),
                warnings_json: "[]".into(),
            })
            .unwrap();
        Arc::new(Mutex::new(store))
    }

    /// The repro: the exact nesting from `evaluate_global_for`, against a real store and the real
    /// `doc_from_snapshot`. Bounded by a join deadline, since the failure mode is a park, not a panic.
    #[test]
    fn gathering_a_safes_doc_does_not_deadlock_on_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_snapshot(dir.path());

        let settings: crate::settings::Settings =
            toml::from_str("[mcp]\n[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n").unwrap();

        // Calls the production helper, on a worker thread with a deadline, so an unbounded test does
        // not hang the suite.
        let (tx, rx) = std::sync::mpsc::channel();
        let s = store.clone();
        std::thread::spawn(move || {
            let docs = super::governed_docs(&s, &settings, &["base_safe".to_string()]);
            let _ = tx.send(docs.len());
        });

        match rx.recv_timeout(std::time::Duration::from_secs(10)) {
            Ok(n) => assert_eq!(n, 1, "the governed safe's doc must be gathered"),
            Err(_) => panic!(
                "DEADLOCK: `governed_docs` did not complete in 10s for ONE safe. The store guard \
                 is still held when `doc_from_snapshot` locks it again — std::sync::Mutex is not \
                 reentrant, so the thread parks forever. This is the production hang this test reproduces."
            ),
        }
    }

    /// The production line must not hold a guard across the call that re-locks.
    ///
    /// A source guard: it proves the shipped shape, which the runtime test above cannot.
    #[test]
    fn no_lock_guard_is_alive_across_a_call_that_re_locks_the_same_mutex() {
        // Production code only. This test names the bad shape as a literal, so scanning the whole file
        // would match the guard against itself.
        const FULL: &str = include_str!("mod.rs");
        let src = FULL.split("\n#[cfg(test)]").next().expect("a prod prefix");
        assert!(
            !src.contains(".lock().unwrap().latest_snapshot(safe) {"),
            "the docs-gather loop holds the store guard across `doc_from_snapshot`, which locks \
             the same mutex — a self-deadlock. Bind the row in its own scope first."
        );
        // …and the fixed shape is present: the read is scoped, then used. The braces are the fix.
        assert!(
            src.contains("let row = { store.lock().unwrap().latest_snapshot(safe) };"),
            "the row must be read in a scope that ENDS before the doc is built"
        );
    }
}

/// No read surface may contradict the enforcement path.
#[cfg(test)]
mod governing_state_tests {
    /// Every surface that reports mandate state must go through the one resolution, at source.
    /// A grep-level guard: "there is one answer" is a property of the call sites, not of any output.
    #[test]
    fn no_surface_resolves_mandate_state_on_its_own() {
        // The list is every file that can gate or report mandate state.
        let sites = [
            ("src/pipeline/mod.rs", include_str!("mod.rs")),
            ("src/owner/mod.rs", include_str!("../owner/mod.rs")),
            ("src/tools/mod.rs", include_str!("../tools/mod.rs")),
            (
                "src/writes/execute.rs",
                include_str!("../writes/execute.rs"),
            ),
        ];
        let mut findings = Vec::new();
        for (name, src) in sites {
            let prod = src.split("\n#[cfg(test)]").next().unwrap_or(src);
            for (i, line) in prod.lines().enumerate() {
                let t = line.trim();
                if t.starts_with("//") {
                    continue;
                }
                // The per-chain lookup is legitimate in exactly two places: `governing_mandate_from` (the
                // shared resolver's ctx-free core) and `policy_for`'s per-chain arm.
                if t.contains("mandates.active_per_chain(") {
                    // Which function is this line in? Scan back to the nearest item-level `fn`; the enclosing
                    // function is the property, not a line window.
                    let before: Vec<&str> = prod.lines().take(i).collect();
                    let enclosing = before
                        .iter()
                        .rev()
                        .find_map(|l| {
                            let lt = l.trim_start();
                            if l.len() - lt.len() > 4 {
                                return None;
                            }
                            let mut rest = lt;
                            for kw in ["pub(crate) ", "pub ", "async ", "unsafe "] {
                                if let Some(r) = rest.strip_prefix(kw) {
                                    rest = r;
                                }
                            }
                            rest.strip_prefix("fn ")
                                .and_then(|r| r.split(['(', '<']).next())
                        })
                        .unwrap_or("<unknown>");
                    // Sanctioned: the shared resolver itself, and `policy_with`'s per-chain arm.
                    if !matches!(enclosing, "governing_mandate_from" | "policy_with") {
                        findings.push(format!("{name}:{} (in `{enclosing}`): {t}", i + 1));
                    }
                }
            }
        }
        assert!(
            findings.is_empty(),
            "a surface resolves mandate state itself instead of through \
             `pipeline::governing_mandate` — under G1 it will report a DORMANT per-chain \
             version as governing, which is what told the operator `global.enforced = false` \
             while G1 v4 was deciding their actions:\n  {}",
            findings.join("\n  ")
        );
    }

    /// The surfaces report the governing schema, not just a number: an operator reading
    /// `mandate_version: 4` with no schema cannot tell which document it belongs to. Every surface
    /// writes the shared stamp value, which always carries the schema.
    #[test]
    fn the_surfaces_name_the_schema_they_are_reporting() {
        const PIPE: &str = include_str!("mod.rs");
        const OWNER: &str = include_str!("../owner/mod.rs");
        const TOOLS: &str = include_str!("../tools/mod.rs");
        assert!(
            PIPE.contains("stamp.embed(&mut out);"),
            "get_portfolio's policy block must embed the stamp"
        );
        assert!(OWNER.contains("stamp.embed(&mut out);"), "owner page");
        assert!(TOOLS.contains("stamp.summary()"), "verify_setup");
    }

    /// Exactly one producer of a `GovernanceStamp`: a struct literal anywhere but
    /// `governing_mandate` is another description of governance waiting to disagree.
    #[test]
    fn the_governance_stamp_has_exactly_one_producer() {
        for (name, src) in [
            ("pipeline", include_str!("mod.rs")),
            ("tools", include_str!("../tools/mod.rs")),
            ("owner", include_str!("../owner/mod.rs")),
            ("engine", include_str!("../policy/engine.rs")),
            ("exposure", include_str!("../portfolio/exposure.rs")),
            ("g1_runtime", include_str!("../policy/g1_runtime.rs")),
        ] {
            // Production code only: the type's own tests build stamps to assert things about them.
            let prod = src.split("\n#[cfg(test)]").next().unwrap_or(src);
            let built = prod.matches("GovernanceStamp {").count();
            if name != "pipeline" {
                assert_eq!(
                    built, 0,
                    "`{name}` constructs a GovernanceStamp; only `pipeline::governing_mandate` may"
                );
                continue;
            }
            // In `pipeline`, every literal must sit inside `governing_mandate`: two of them, one per schema
            // arm. The stamps live in the ctx-free core; the public `governing_mandate` above it is a
            // delegator with none.
            let body = prod
                .split("pub fn governing_mandate_from")
                .nth(1)
                .and_then(|s| s.split("\n/// What governs the FLEET").next())
                .expect("governing_mandate_from is defined above fleet_governance");
            assert_eq!(
                body.matches("GovernanceStamp {").count(),
                built,
                "a GovernanceStamp is built in `pipeline` OUTSIDE `governing_mandate` — that is a \
                 second description of governance, which is the whole defect"
            );
        }

        // And nobody writes the keys it owns by hand (`enforced: false` in particular).
        let exposure = include_str!("../portfolio/exposure.rs");
        let prod = exposure.split("\n#[cfg(test)]").next().unwrap_or(exposure);
        assert!(
            !prod.contains("enforced: false"),
            "the fleet block's `enforced` must be DERIVED from the stamp, never asserted"
        );
        assert!(
            prod.contains("enforced: governance.is_some()"),
            "…and derived exactly there"
        );
    }

    /// An evaluation record cannot exist without saying what governed it.
    ///
    /// Mostly enforced by the compiler: `evaluate` returns a `PolicyDraft`, every reporting path
    /// wants a `PolicyResult`, and the only bridge takes a stamp. The guard exists because that
    /// rests on `stamp` being the sole constructor; a hand-written `PolicyResult { .. }` literal
    /// elsewhere would restore an optional field.
    #[test]
    fn a_policy_result_can_only_be_built_by_stamping_a_draft() {
        const ENGINE: &str = include_str!("../policy/engine.rs");
        let prod = ENGINE.split("\n#[cfg(test)]").next().unwrap_or(ENGINE);

        // A struct literal, not the signature `-> PolicyResult {`, the definition, or an
        // `impl … for PolicyResult {`: the guard reads whole lines.
        let literals = prod
            .lines()
            .filter(|l| l.trim_start() == "PolicyResult {")
            .count();
        assert_eq!(
            literals, 1,
            "a `PolicyResult` is built somewhere other than `PolicyDraft::stamp` — the stamp \
             must be the only way a decision becomes reportable"
        );
        let stamp_fn = prod
            .split("pub fn stamp(")
            .nth(1)
            .expect("PolicyDraft::stamp exists");
        assert!(
            stamp_fn.starts_with("self, governance:"),
            "…and it must TAKE the governance, not default it"
        );
        assert!(
            prod.contains(") -> PolicyDraft {"),
            "`evaluate` must return a draft: an engine that could emit a finished record would \
             be emitting one that describes governance it cannot see"
        );

        // The pipeline stamps with the same resolution it evaluated under, not a second lookup.
        const PIPE: &str = include_str!("mod.rs");
        assert!(
            PIPE.contains("let (mandate, stamp) = match &mixed_refusal {")
                && PIPE.contains("let result = result.stamp(stamp);"),
            "policy_for must stamp with the stamp that came back with the mandate"
        );
    }
}

/// The coherence guard: the surfaces agree, and they agree with the artifact.
///
/// The outputs carry the same value: both per-safe resolutions, the fleet stamp, the owner-page
/// status, the fleet block's rendering, and the artifact on disk. A full `simulate_action`
/// needs anvil and RPC and is asserted in `tests/e2e_policy.rs`; here the evaluation record is
/// covered structurally (pinned by `the_per_chain_arm_is_the_original_lookup`).
#[cfg(all(test, feature = "write"))]
mod stamp_coherence_tests {
    use super::*;
    use crate::governance::GovernanceStamp;

    const SIGNER: &str = "0x5e58aB7B7B0c5B0F0b8d0F0e0D0c0B0a09080706";
    const DIGEST: &str = "0x1fda0000000000000000000000000000000000000000000000000000000001693";

    fn settings_two_safes(dir: &std::path::Path) -> crate::settings::Settings {
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
mainnet = "http://127.0.0.1:1"
base = "http://127.0.0.1:1"
[safes.base_safe]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
mandate_path = "{base_mandate}"
[safes.mainnet_safe]
chain = "mainnet"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
mandate_path = "{mainnet_mandate}"
"#,
            root = env!("CARGO_MANIFEST_DIR"),
            base_mandate = dir.join("base_safe.toml").display(),
            mainnet_mandate = dir.join("mainnet_safe.toml").display(),
        );
        ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap()
    }

    fn per_chain_mandate(machine: &str, version: u64) -> String {
        format!(
            "[mandate]\nversion = {version}\nmachine = \"{machine}\"\n\n\
             [caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\n\
             [cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 12\n\n\
             [review]\nmode = \"explicit_approval\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n"
        )
    }

    /// A signed G1 document, exactly as the owner endpoint writes one.
    fn signed_g1(version: u64) -> crate::policy::global::GlobalMandate {
        let mut g = crate::policy::global::parse_global(&format!(
            "[mandate]\nschema = \"g1\"\nversion = {version}\n\
             safes = [\"base_safe\", \"mainnet_safe\"]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
             [global.review]\nmode = \"explicit_approval\"\n\
             above_per_tx = \"100\"\nabove_daily = \"500\"\n"
        ))
        .expect("the fixture parses");
        g.mandate.activated_by = Some(SIGNER.into());
        g.mandate.activation_keccak = Some(DIGEST.into());
        g
    }

    /// Read the stamp back out of a surface's JSON, the way a consumer does.
    fn stamp_in(v: &serde_json::Value) -> Option<GovernanceStamp> {
        serde_json::from_value(v.get("governance")?.clone()).ok()
    }

    #[tokio::test]
    async fn every_surface_reports_the_same_governance_under_g1() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("base_safe.toml"),
            per_chain_mandate("base_safe", 2),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("mainnet_safe.toml"),
            per_chain_mandate("mainnet_safe", 3),
        )
        .unwrap();
        let settings = settings_two_safes(dir.path());
        let global_path = dir.path().join("mandates").join("global.toml");
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx_with_global(
            &settings,
            global_path.clone(),
        )
        .await;

        // Rolled back: nothing governs the fleet, and it says so. The per-chain mandates are different
        // documents, so there is no fleet-level answer.
        assert!(fleet_governance(&ctx).is_none());
        let fleet = crate::portfolio::exposure::roll_up(&[], fleet_governance(&ctx));
        assert!(
            !fleet.enforced,
            "an ungoverned fleet must report enforced=false — derived, not asserted"
        );
        for (safe, v) in [("base_safe", 2), ("mainnet_safe", 3)] {
            let (_, stamp) = governing_mandate(&ctx, safe, "OPEN").expect("per-chain governs");
            assert_eq!(stamp.schema, "per_chain");
            assert_eq!(stamp.version, v);
            assert!(stamp.enforced, "a per-chain mandate is still enforced");
            assert!(stamp.activated_by.is_none());
        }

        // G1 v5, signed.
        ctx.mandates
            .activate_global(&signed_g1(5))
            .expect("activates");

        let base = governing_mandate(&ctx, "base_safe", "OPEN")
            .expect("g1 governs")
            .1;
        let mainnet = governing_mandate(&ctx, "mainnet_safe", "OPEN")
            .expect("g1 governs")
            .1;
        let fleet_stamp = fleet_governance(&ctx).expect("one document governs the whole fleet");

        // One value, everywhere.
        assert_eq!(base, mainnet, "two safes under one document disagreed");
        assert_eq!(base, fleet_stamp, "the FLEET disagreed with its members");
        assert_eq!(base.schema, "g1");
        assert_eq!(base.version, 5);
        assert_eq!(base.activated_by.as_deref(), Some(SIGNER));
        assert_eq!(base.activation_keccak.as_deref(), Some(DIGEST));

        // …and it is the artifact's, not something assembled in memory.
        let on_disk =
            crate::policy::global::parse_global(&std::fs::read_to_string(&global_path).unwrap())
                .expect("the written document parses");
        assert_eq!(base.version, on_disk.mandate.version);
        assert_eq!(base.activated_by, on_disk.mandate.activated_by);
        assert_eq!(base.activation_keccak, on_disk.mandate.activation_keccak);
        assert_eq!(base.provenance, on_disk.provenance());

        // The serialized surfaces, deserialized back out so this asserts what a consumer receives.
        let owner_status = crate::owner::policy_state_json(&ctx, "base_safe");
        assert_eq!(
            stamp_in(&owner_status).as_ref(),
            Some(&base),
            "the owner page reported different governance from the resolution"
        );
        assert_eq!(owner_status["mandate_version"], serde_json::json!(5));
        assert_eq!(owner_status["schema"], serde_json::json!("g1"));
        assert_eq!(owner_status["enforced"], serde_json::json!(true));

        let fleet = crate::portfolio::exposure::roll_up(&[], fleet_governance(&ctx));
        assert!(
            fleet.enforced,
            "THE defect this test pins: the fleet block reported enforced=false while G1 v5 governed \
             every safe in it"
        );
        assert_eq!(fleet.governance.as_ref(), Some(&base));
        let fleet_json = serde_json::to_value(&fleet).unwrap();
        assert_eq!(stamp_in(&fleet_json).as_ref(), Some(&base));

        // Rolled back again: every surface returns together.
        ctx.mandates.deactivate_global().expect("rolls back");
        assert!(fleet_governance(&ctx).is_none());
        let after = crate::owner::policy_state_json(&ctx, "base_safe");
        assert_eq!(after["schema"], serde_json::json!("per_chain"));
        assert_eq!(after["mandate_version"], serde_json::json!(2));
        assert_eq!(
            stamp_in(&after).and_then(|s| s.activated_by),
            None,
            "a rolled-back fleet must not keep reporting the G1 signer"
        );
        let fleet = crate::portfolio::exposure::roll_up(&[], fleet_governance(&ctx));
        assert!(!fleet.enforced);
    }

    /// A mixed fleet has no governance to report, and reports none.
    #[tokio::test]
    async fn a_mixed_fleet_reports_no_governance_at_all() {
        let dir = tempfile::tempdir().unwrap();
        for (m, v) in [("base_safe", 2), ("mainnet_safe", 3)] {
            std::fs::write(
                dir.path().join(format!("{m}.toml")),
                per_chain_mandate(m, v),
            )
            .unwrap();
        }
        let settings = settings_two_safes(dir.path());
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx_with_global(
            &settings,
            dir.path().join("mandates").join("global.toml"),
        )
        .await;

        // A document naming one of the two configured safes: activation refuses it, so write it by
        // hand (the state a config edit produces when a safe is added after signing).
        let mut partial = signed_g1(5);
        partial.mandate.safes = vec!["base_safe".into()];
        let path = ctx.mandates.global_mandate_path().to_path_buf();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, toml::to_string_pretty(&partial).unwrap()).unwrap();

        assert!(matches!(
            ctx.mandates.schema_state(),
            crate::policy::g1_runtime::SchemaState::Mixed { .. }
        ));
        assert!(governing_mandate(&ctx, "base_safe", "OPEN").is_none());
        assert!(governing_mandate(&ctx, "mainnet_safe", "OPEN").is_none());
        assert!(fleet_governance(&ctx).is_none());

        let status = crate::owner::policy_state_json(&ctx, "base_safe");
        assert_eq!(status["active"], serde_json::json!(false));
        assert_eq!(status["enforced"], serde_json::json!(false));
        assert!(
            status["governance"].is_null(),
            "a mixed fleet must name no governing document — the one it half-has is exactly \
             what a reader would act on"
        );
    }
}

/// The G1 concentration cap, driven end-to-end through `global_gate` from a real
/// `GatheredFacts` on a 6-decimal safe rather than a hand-built `GlobalFacts`, so the raw value
/// at the safe's decimals is rescaled to the 18-decimal basis before comparison.
#[cfg(all(test, feature = "write"))]
mod concentration_scale_tests {
    use super::*;
    use alloy::primitives::{Address, U256};

    fn settings_one_usdc_safe() -> crate::settings::Settings {
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
[safes.usdc_safe]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#,
            root = env!("CARGO_MANIFEST_DIR"),
        );
        ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap()
    }

    /// A G1 document capping position concentration at 20% of global NAV.
    fn g1_concentration_20() -> crate::policy::global::GlobalMandate {
        crate::policy::global::parse_global(
            "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"usdc_safe\"]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"100000\"\ndaily_deployment = \"1000000\"\n\
             max_position_concentration_pct = 20\n\
             [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"1\"\nabove_daily = \"1\"\n",
        )
        .expect("the G1 fixture parses")
    }

    /// A snapshot giving the safe a global NAV of exactly 10,000 USDC (6-dp).
    fn seed_nav_10k(ctx: &PipelineCtx) {
        let row = crate::indexer::SnapshotRow {
            machine: "usdc_safe".into(),
            block: 1,
            ts_unix: chrono::Utc::now().timestamp(),
            nav: "10000.00".into(),
            nav_currency: "USDC".into(),
            positions_json: "[]".into(),
            balances_json: "[]".into(),
            guardrails_json: "{}".into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        };
        ctx.indexer.lock().unwrap().insert_snapshot(&row).unwrap();
    }

    /// A normal transfer from Base has arrived, and the receiving network's connection is slow: it
    /// answers from an older block, hasn't answered for an hour, or never said in which block the
    /// money came. An ordinary increase on Base goes through each time, as with a good connection.
    /// One past the limit is still refused as such, never because the total is unknown.
    #[tokio::test]
    async fn a_slow_connection_at_the_receiver_never_stops_trading_at_the_sender() {
        for (case, noted, handed_over, receiver_block, receiver_nav, receiver_age) in [
            ("good", "received_mint_unread@500", true, 500, "8000.00", 5),
            (
                "older block",
                "received_mint_unread@500",
                true,
                499,
                "5000.00",
                5,
            ),
            (
                "no answer",
                "received_mint_unread@500",
                true,
                500,
                "8000.00",
                3_600,
            ),
            (
                "block unknown",
                "received_mint_unread",
                false,
                500,
                "8000.00",
                5,
            ),
        ] {
            let mut settings = settings_one_usdc_safe();
            let cfg = settings.machines["usdc_safe"].clone();
            let mut receiver = cfg.clone();
            receiver.chain = "mainnet".into();
            receiver.safe = Address::repeat_byte(0x22);
            settings
                .machines
                .insert("receiver".into(), receiver.clone());
            let ctx =
                crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
            let now = chrono::Utc::now().timestamp();
            let op = |value: &str| serde_json::json!([{"op_id": "op", "value_raw": value}]);
            let row = |machine: &str, block: u64, age: i64, nav: &str, g: serde_json::Value| {
                crate::indexer::SnapshotRow {
                    machine: machine.into(),
                    block,
                    ts_unix: now - age,
                    nav: nav.into(),
                    nav_currency: "USDC".into(),
                    positions_json: "[]".into(),
                    balances_json: "[]".into(),
                    guardrails_json: g.to_string(),
                    warnings_json: "[]".into(),
                    nav_decimals: Some(6),
                }
            };
            let sent = if handed_over {
                let g = serde_json::json!({
                    "in_flight_valuation": op("0"), "in_flight_in_balances": [],
                    "in_flight_handed_over": op("3000000000"),
                });
                row("usdc_safe", 200, 10, "7000.00", g)
            } else {
                let g = serde_json::json!({
                    "in_flight_valuation": op("3000000000"), "in_flight_in_balances": [],
                });
                row("usdc_safe", 200, 10, "10000.00", g)
            };
            let identity = serde_json::json!({"snapshot_identity": {
                "chain": "mainnet", "safe": receiver.safe, "module": receiver.module,
                "currency": Address::ZERO,
            }});
            let received = row(
                "receiver",
                receiver_block,
                receiver_age,
                receiver_nav,
                identity,
            );
            let detail = serde_json::json!({
                "bridge": "cctp_v2", "bridge_id": 3, "source_chain": "base",
                "dest_chain": "mainnet", "dest_chain_id": 1, "input_token": cfg.safe,
                "output_token": cfg.safe, "input_amount": "3000000000",
                "min_output_amount": "3000000000", "output_amount": "3000000000",
                "recipient": receiver.safe, "sent_block": 100, "sent_unix": now - 7_200,
                "state": "sent", "settled_by": noted,
            });
            {
                let store = ctx.indexer.lock().unwrap();
                store.insert_snapshot(&sent).unwrap();
                store.insert_snapshot(&received).unwrap();
                store
                    .record_operation(&crate::indexer::store::OperationRow {
                        id: "op".into(),
                        machine: "usdc_safe".into(),
                        kind: "bridge".into(),
                        status: "pending".into(),
                        reason_code: None,
                        reason: None,
                        remediation: None,
                        tx_hash: Some("0xabc".into()),
                        detail_json: detail.to_string(),
                        created_unix: now - 7_200,
                        updated_unix: now - 30,
                    })
                    .unwrap();
            }
            let mut g1 = g1_concentration_20();
            g1.mandate.safes.push("receiver".into());
            // A reading left out for its age makes every share larger: that is the existing rule.
            if case != "no answer" {
                g1.chains.insert(
                    "base".into(),
                    crate::policy::global::ChainOverlay {
                        max_nav_allocation_pct: Some(90),
                        ..Default::default()
                    },
                );
            }
            let mut facts = facts_9k_position();
            facts.position_value_after_raw = Some(U256::from(1_000_000_000u64));
            let (denial, _, _) =
                global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
            assert!(denial.is_none(), "{case}: {denial:?}");

            let (denial, _, _) = global_gate(
                &ctx,
                "usdc_safe",
                &cfg,
                &g1,
                &facts_9k_position(),
                true,
                true,
            )
            .await;
            let rule = denial.expect("past the limit").rule;
            assert_eq!(rule, "global.caps.concentration", "{case}");
        }
    }

    /// 20% of 10,000: the position limit handed to a refusal's words is what the overall check allows,
    /// to the smallest unit.
    #[tokio::test]
    async fn the_overall_position_limit_named_is_the_one_checked() {
        let settings = settings_one_usdc_safe();
        let cfg = settings.machines["usdc_safe"].clone();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let g1 = g1_concentration_20();
        let mut facts = facts_9k_position();
        let (denial, _, provenance) =
            global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        assert_eq!(denial.unwrap().rule, "global.caps.concentration");
        let limit = in_units(provenance.unwrap().position_limit.unwrap(), 6).unwrap();
        assert_eq!(limit, U256::from(2_000_000_000u64));
        for (value, passes) in [(limit, true), (limit + U256::from(1u64), false)] {
            facts.position_value_after_raw = Some(value);
            let (denial, _, _) =
                global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
            assert_eq!(denial.is_none(), passes, "{value}: {denial:?}");
        }
    }

    /// The facts the pipeline builds for a deposit taking a position to 9,000 USDC (90% of the
    /// 10,000 NAV) on a 6-decimal safe.
    fn facts_9k_position() -> GatheredFacts {
        GatheredFacts {
            accounting_measured: true,
            facts_unconfirmed: None,
            breaker_cooldown_s: None,
            notional_raw: Some(U256::from(9_000_000_000u64)),
            swap_into_accounting: false,
            is_debt_position: false,
            position_id: Some("pos-1".into()),
            nav_raw: None,
            // 9,000 USDC at the safe's six decimals: the raw value the seam must rescale to the global
            // 18-decimal basis before comparing.
            position_value_after_raw: Some(U256::from(9_000_000_000u64)),
            nav_unavailable_reason: None,
            core_exposure: None,
            core_order_direction: None,
            core_open_position: None,
            core_close_unread: false,
            ccy_decimals: 6,
            acct_ccy: Address::ZERO,
            matrix: None,
            is_core_order: false,
            perp: None,
        }
    }

    #[tokio::test]
    async fn allocation_counts_distinct_same_chain_safes_once_and_refuses_missing_or_stale_values()
    {
        let mut settings = settings_one_usdc_safe();
        let cfg = settings.machines["usdc_safe"].clone();
        let mut second = cfg.clone();
        second.safe = Address::repeat_byte(0x22);
        settings.machines.insert("second".into(), second);
        settings.machines.insert("alias".into(), cfg.clone());
        let mut other = cfg;
        other.chain = "mainnet".into();
        settings.machines.insert("other".into(), other);
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let one = governed_docs(&ctx.indexer, &settings, &["usdc_safe".into()])
            .pop()
            .unwrap();
        let mut second_doc = one.clone();
        second_doc.machine = "second".into();
        second_doc.nav.amount = "10000.000001".into();
        let mut alias = one.clone();
        alias.machine = "alias".into();
        let mut other_doc = one.clone();
        other_doc.machine = "other".into();
        other_doc.chain = "ethereum".into();
        other_doc.nav.amount = "20000".into();
        let safes = vec![
            "usdc_safe".into(),
            "second".into(),
            "alias".into(),
            "other".into(),
        ];
        let docs = unique_governed_docs(
            vec![one.clone(), second_doc.clone(), alias, other_doc],
            &settings,
        );
        assert_eq!(
            docs.len(),
            3,
            "alias must not inflate global denominator either"
        );
        let total = governed_chain_nav(
            &docs,
            &settings,
            &safes,
            "base",
            &crate::pipeline::tests::test_nav_store(),
        )
        .unwrap();
        assert_eq!(
            total,
            crate::portfolio::Signed::parse_humanized("20000.000001", 18).unwrap()
        );
        let mut g1 = g1_concentration_20();
        g1.mandate.safes = safes.clone();
        g1.global.caps.max_position_concentration_pct = None;
        g1.chains.insert(
            "base".into(),
            crate::policy::global::ChainOverlay {
                max_nav_allocation_pct: Some(30),
                ..Default::default()
            },
        );
        // Acting Safe is under 30%, combined chain is above it.
        let f = crate::policy::global_eval::GlobalFacts {
            global_nav: Some(
                crate::portfolio::Signed::parse_humanized("40000.000001", 18).unwrap(),
            ),
            basis: crate::policy::global_eval::NavBasis::Conservative,
            deployments: &[],
            chain: "base",
            chain_nav: Some(total),
            protocol: None,
            position_id: None,
            is_debt_position: false,
            position_after: None,
            is_increase: true,
            is_core_order: false,
            core_spot: false,
            perp: None,
        };
        assert_eq!(
            crate::policy::global_eval::evaluate_global(&g1, &f)
                .0
                .unwrap()
                .rule,
            "chains.max_nav_allocation_pct"
        );
        let missing = docs
            .iter()
            .filter(|d| d.machine != "second")
            .cloned()
            .collect::<Vec<_>>();
        assert!(
            governed_chain_nav(
                &missing,
                &settings,
                &safes,
                "base",
                &crate::pipeline::tests::test_nav_store()
            )
            .is_none()
        );
        let mut stale = docs.clone();
        stale
            .iter_mut()
            .find(|d| d.machine == "second")
            .unwrap()
            .data_age_seconds = i64::MAX;
        assert!(
            governed_chain_nav(
                &stale,
                &settings,
                &safes,
                "base",
                &crate::pipeline::tests::test_nav_store()
            )
            .is_none()
        );
        let mut incomparable = docs;
        incomparable[0].nav.currency = "OTHER".into();
        assert!(
            governed_chain_nav(
                &incomparable,
                &settings,
                &safes,
                "base",
                &crate::pipeline::tests::test_nav_store()
            )
            .is_none()
        );
        let unknown = crate::policy::global_eval::GlobalFacts {
            chain_nav: None,
            ..f
        };
        assert_eq!(
            crate::policy::global_eval::evaluate_global(&g1, &unknown)
                .0
                .unwrap()
                .rule,
            "chains.max_nav_allocation_pct.unverifiable"
        );
        let exit = crate::policy::global_eval::GlobalFacts {
            is_increase: false,
            is_core_order: false,
            core_spot: false,
            perp: None,
            ..unknown
        };
        assert!(
            crate::policy::global_eval::evaluate_global(&g1, &exit)
                .0
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_90pct_position_on_a_6dp_safe_breaches_a_20pct_global_cap() {
        let settings = settings_one_usdc_safe();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let g1 = g1_concentration_20();

        let (denial, rules, _prov) = global_gate(
            &ctx,
            "usdc_safe",
            &cfg,
            &g1,
            &facts_9k_position(),
            true,
            true,
        )
        .await;

        assert!(
            rules.iter().any(|r| r.contains("concentration")),
            "the concentration rule must have RUN (rules: {rules:?})"
        );
        let denial = denial.expect(
            "a 9,000 USDC position is 90% of a 10,000 USDC global NAV and must breach the 20% \
             cap — on today's seam it is compared as 9,000 raw-6dp against 10,000 at 18dp \
             (off by 10^12) and sails through",
        );
        assert_eq!(denial.rule, "global.caps.concentration");
    }

    /// A perp increase's facts. `exposure` amounts are whole USDC on the test Safe's 6-decimal accounting currency.
    fn core_increase(
        exposure: std::result::Result<(u64, u64, u64), core_perp::Gap>,
    ) -> GatheredFacts {
        let usdc = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        let mut facts = facts_9k_position();
        facts.is_core_order = true;
        facts.core_order_direction = Some(crate::policy::engine::Direction::Increase);
        facts.position_id = Some("1103".into());
        facts.nav_unavailable_reason = exposure.err().map(core_perp::Gap::sentence);
        facts.core_exposure = Some(
            exposure
                .map(|(value, position, account)| core_perp::CoreExposure {
                    account_value: usdc(value),
                    position_margin_after: usdc(position),
                    account_margin_after: usdc(account),
                    protocol: "hyperliquid".into(),
                    block: 7,
                    block_hash: None,
                    dex_count: 1,
                    declared_dexes: vec![(0, String::new())],
                    conversion_price: U256::from(1_000_000u64),
                    block_timestamp: 0,
                    info: String::new(),
                    spot: false,
                })
                .map_err(|gap| core_perp::ExposureGap::new(gap, "measured detail")),
        );
        facts
    }

    /// An increase whose Hyperliquid account could not be read never falls back to the EVM-only
    /// total; a verified read is counted (below). `max_group_leverage` does not trigger it: Core
    /// orders answer to `max_perp_leverage`. Exits are never refused by it.
    #[tokio::test]
    async fn an_unverified_hyperliquid_account_never_falls_back_to_the_evm_only_total() {
        let settings = settings_one_usdc_safe();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let facts = core_increase(Err(core_perp::Gap::Unreadable));
        for cap in 0..4 {
            let mut g1 = g1_concentration_20();
            g1.global.caps.max_position_concentration_pct = (cap == 0).then_some(20);
            g1.global.caps.max_protocol_concentration_pct = (cap == 1).then_some(20);
            g1.global.caps.max_group_leverage = (cap == 2).then(|| "2".into());
            if cap == 3 {
                g1.chains.insert(
                    "base".into(),
                    crate::policy::global::ChainOverlay {
                        max_nav_allocation_pct: Some(20),
                        ..Default::default()
                    },
                );
            }
            let (denial, _, _) =
                global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
            if cap == 2 {
                // No perp limit, so the group limit binds perps; with no verified Core equity it refuses as unverifiable.
                assert_eq!(
                    denial.unwrap().rule,
                    "global.caps.max_perp_leverage.unverifiable"
                );
            } else {
                let denial = denial.unwrap();
                assert_eq!(denial.rule, "global.core_exposure.unverifiable");
                assert_eq!(denial.explanation, core_perp::NAV_REASON);
                assert_eq!(denial.remediation.as_deref(), Some("try again shortly"));
                assert!(!denial.explanation.contains("measured detail"));
            }
            let (denial, _, _) =
                global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, false, true).await;
            assert!(denial.is_none(), "exits are never refused");
        }
        let mut g1 = g1_concentration_20();
        g1.global.caps.max_position_concentration_pct = None;
        let (denial, _, _) = global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        assert!(
            denial.is_none(),
            "absolute-only mandates retain their separate caps"
        );
    }

    /// A preset-style 20% cap, $10,000 on the Safe and $1,000 in the Hyperliquid account. The
    /// position counts by its posted margin against the combined $11,000.
    #[tokio::test]
    async fn a_perp_increase_inside_the_limits_goes_through_and_one_outside_is_refused_in_numbers()
    {
        let settings = settings_one_usdc_safe();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let g1 = g1_concentration_20();
        // $2,100 of margin is 19.1% of $11,000, inside. Against the EVM-only $10,000 it would be 21%:
        // the account is in the total.
        let (denial, rules, _) = global_gate(
            &ctx,
            "usdc_safe",
            &cfg,
            &g1,
            &core_increase(Ok((1_000, 2_100, 2_100))),
            true,
            true,
        )
        .await;
        assert!(denial.is_none(), "{denial:?}");
        assert!(rules.iter().any(|r| r == "global.caps.concentration"));
        // $2,300 is 20.9% — refused, in plain numbers.
        let (denial, _, _) = global_gate(
            &ctx,
            "usdc_safe",
            &cfg,
            &g1,
            &core_increase(Ok((1_000, 2_300, 2_300))),
            true,
            true,
        )
        .await;
        let denial = denial.unwrap();
        assert_eq!(denial.rule, "global.caps.concentration");
        for words in ["2300.00 of margin", "21%", "11000.00", "Your limit is 20%"] {
            assert!(denial.explanation.contains(words), "{}", denial.explanation);
        }
        assert!(!denial.explanation.contains("global."));
        assert!(!denial.explanation.contains("NAV"));
        // A reduction is never refused by it.
        let (denial, _, _) = global_gate(
            &ctx,
            "usdc_safe",
            &cfg,
            &g1,
            &core_increase(Ok((1_000, 9_000, 9_000))),
            false,
            true,
        )
        .await;
        assert!(denial.is_none());
    }

    /// #158 F1: an isolated position still answers to the per-position limit by the margin posted
    /// to it. $5,000 held at 5x with $2,500 posted, $1,000 more ordered, $3,000 in the Hyperliquid
    /// account: the total is $13,000 and 20% of it is $2,600. Leverage alone implies $1,200, inside;
    /// the position really carries $2,500 + $200 = $2,700, so the increase is refused.
    #[tokio::test]
    async fn an_isolated_position_over_the_position_limit_still_refuses_an_increase() {
        let settings = settings_one_usdc_safe();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let g1 = g1_concentration_20();
        let usd = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        let whole = |v: U256| u64::try_from(v / U256::from(1_000_000u64)).unwrap();
        let amounts = crate::reads::hypercore_margin::MarginAmounts {
            account_value: 3_000_000_000,
            margin_used: 2_500_000_000,
            gross_position_notional: 0,
            raw_usd: 0,
        };
        let measure = |isolated: Option<i64>| {
            let (value, position, account) = core_perp::exposure_from(
                &amounts,
                usd(5_000),
                usd(6_000),
                U256::ZERO,
                5,
                1,
                isolated,
            )
            .unwrap();
            (whole(value), whole(position), whole(account))
        };
        // rawUsd on a long is posted margin minus entry notional: 2,500 - 5,000.
        let isolated = measure(Some(-2_500_000_000));
        assert_eq!(isolated.1, 2_700);
        let (denial, _, _) = global_gate(
            &ctx,
            "usdc_safe",
            &cfg,
            &g1,
            &core_increase(Ok(isolated)),
            true,
            true,
        )
        .await;
        let denial = denial.expect("an isolated position over the limit is refused");
        assert_eq!(denial.rule, "global.caps.concentration");
        assert!(
            denial.explanation.contains("2700.00 of margin"),
            "{}",
            denial.explanation
        );
        // The same position on cross margin is measured by its leverage and goes through.
        let cross = measure(None);
        assert_eq!(cross.1, 1_200);
        let (denial, _, _) = global_gate(
            &ctx,
            "usdc_safe",
            &cfg,
            &g1,
            &core_increase(Ok(cross)),
            true,
            true,
        )
        .await;
        assert!(denial.is_none(), "{denial:?}");
    }

    /// Protocol half: every margin on the account counts toward the protocol, not only this position's.
    #[tokio::test]
    async fn the_whole_hyperliquid_margin_counts_toward_the_protocol_limit() {
        let settings = settings_one_usdc_safe();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let mut g1 = g1_concentration_20();
        g1.global.caps.max_position_concentration_pct = None;
        g1.global.caps.max_protocol_concentration_pct = Some(30);
        // 3,200 of 11,000 = 29.1%: inside.
        let (denial, _, _) = global_gate(
            &ctx,
            "usdc_safe",
            &cfg,
            &g1,
            &core_increase(Ok((1_000, 100, 3_200))),
            true,
            true,
        )
        .await;
        assert!(denial.is_none(), "{denial:?}");
        // 3,400 of 11,000 = 30.9%: refused although this position is small.
        let (denial, _, _) = global_gate(
            &ctx,
            "usdc_safe",
            &cfg,
            &g1,
            &core_increase(Ok((1_000, 100, 3_400))),
            true,
            true,
        )
        .await;
        let denial = denial.unwrap();
        assert_eq!(denial.rule, "global.caps.protocol_concentration");
        for words in ["hyperliquid", "3400.00", "31%", "Your limit is 30%"] {
            assert!(denial.explanation.contains(words), "{}", denial.explanation);
        }
    }

    /// The Hyperliquid account is in the total but not in the chain's share. $10,000 on the Safe's
    /// chain, $10,000 in the account, a 60% cap: the chain holds 50% of $20,000. Counted into the
    /// chain it would be 100%; left out of the total it would also be 100%.
    #[tokio::test]
    async fn the_hyperliquid_account_is_in_the_total_but_not_in_the_chain_share() {
        let settings = settings_one_usdc_safe();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let mut g1 = g1_concentration_20();
        g1.global.caps.max_position_concentration_pct = None;
        g1.chains.insert(
            "base".into(),
            crate::policy::global::ChainOverlay {
                max_nav_allocation_pct: Some(60),
                ..Default::default()
            },
        );
        let (denial, rules, _) = global_gate(
            &ctx,
            "usdc_safe",
            &cfg,
            &g1,
            &core_increase(Ok((10_000, 100, 100))),
            true,
            true,
        )
        .await;
        assert!(denial.is_none(), "{denial:?}");
        assert!(rules.iter().any(|r| r == "chains.max_nav_allocation_pct"));
        // $1,000 in the account: the chain is 90.9% of $11,000 — refused.
        let (denial, _, _) = global_gate(
            &ctx,
            "usdc_safe",
            &cfg,
            &g1,
            &core_increase(Ok((1_000, 100, 100))),
            true,
            true,
        )
        .await;
        assert_eq!(denial.unwrap().rule, "chains.max_nav_allocation_pct");
    }

    /// With the account verified, the perp leverage limit still applies unchanged and separately,
    /// and a Core figure that cannot be put on the global basis refuses instead of being skipped.
    #[tokio::test]
    async fn a_verified_account_never_skips_the_perp_leverage_limit_or_a_basis_failure() {
        let settings = settings_one_usdc_safe();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let mut g1 = g1_concentration_20();
        g1.global.caps.max_perp_leverage = Some("1.00".into());
        let mut facts = core_increase(Ok((1_000, 100, 100)));
        let perp = |gross: u64, equity: i128| {
            Some(Ok(crate::policy::global_eval::PerpFacts {
                gross_after: U256::from(gross),
                equity,
                block: 7,
                isolated: false,
                isolation_requested_at: 0,
                per_dex: vec![],
            }))
        };
        facts.perp = perp(500_000_000, 1_000_000_000);
        let (denial, _, _) = global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        assert!(denial.is_none(), "{denial:?}");
        facts.perp = perp(2_000_000_000, 1_000_000_000);
        let (denial, _, _) = global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        assert_eq!(denial.unwrap().rule, "global.caps.max_perp_leverage");
        facts.perp = Some(Err("equity unread".into()));
        let (denial, _, _) = global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        assert_eq!(
            denial.unwrap().rule,
            "global.caps.max_perp_leverage.unverifiable"
        );
        // An accounting scale the global basis cannot hold: the total is unknown, so the concentration
        // limit refuses rather than skips.
        let mut facts = core_increase(Ok((1_000, 100, 100)));
        facts.ccy_decimals = 19;
        if let Some(Ok(e)) = &mut facts.core_exposure {
            e.account_value += U256::from(1u8); // a 19th decimal place
        }
        g1.global.caps.max_perp_leverage = None;
        let (denial, _, _) = global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        assert_eq!(
            denial.unwrap().rule,
            "global.caps.concentration.nav_unverifiable"
        );
    }

    /// The gate's total is the stored snapshots (EVM only; the portfolio headline that folds Core
    /// in is a display figure, never stored) plus one pinned account read. $10,000 + $1,000 with
    /// $2,300 of margin is 20.9%, refused. Counting the account twice ($12,000) would make it 19.2%.
    #[tokio::test]
    async fn the_hyperliquid_account_is_counted_once_so_a_double_count_cannot_turn_a_deny_into_an_allow()
     {
        let settings = settings_one_usdc_safe();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let docs = governed_docs(&ctx.indexer, &ctx.settings, &["usdc_safe".into()]);
        assert_eq!(
            docs[0].nav.amount, "10000.00",
            "the base is the stored snapshot alone"
        );
        let (denial, _, _) = global_gate(
            &ctx,
            "usdc_safe",
            &cfg,
            &g1_concentration_20(),
            &core_increase(Ok((1_000, 2_300, 2_300))),
            true,
            true,
        )
        .await;
        let denial = denial.unwrap();
        assert_eq!(denial.rule, "global.caps.concentration");
        assert!(
            denial.explanation.contains("total value of 11000.00"),
            "{}",
            denial.explanation
        );
    }

    /// Each cause reads as its own plain sentence with a remedy that fits it ("try again shortly"
    /// only where a retry can help), and the measured detail never reaches the owner; the cause is
    /// a rule token.
    #[tokio::test]
    async fn each_cause_is_refused_in_its_own_words_with_a_remedy_that_fits() {
        let settings = settings_one_usdc_safe();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let g1 = g1_concentration_20();
        use core_perp::Gap;
        for gap in [
            Gap::Unreadable,
            Gap::Settling,
            Gap::OtherDex,
            Gap::NegativeValue,
        ] {
            let (denial, rules, _) = global_gate(
                &ctx,
                "usdc_safe",
                &cfg,
                &g1,
                &core_increase(Err(gap)),
                true,
                true,
            )
            .await;
            let denial = denial.unwrap();
            assert_eq!(denial.rule, "global.core_exposure.unverifiable");
            assert_eq!(denial.explanation, gap.sentence());
            assert!(denial.explanation.contains("Nothing was sent"));
            assert!(!denial.explanation.contains("measured detail"));
            assert!(!denial.explanation.contains('('));
            let retry = denial.remediation.as_deref() == Some("try again shortly");
            assert_eq!(
                retry,
                matches!(gap, Gap::Unreadable | Gap::Settling),
                "{gap:?}"
            );
            assert!(rules.contains(&format!("global.core_exposure.cause:{}", gap.code())));
        }
        assert!(!core_perp::SETTLING_REASON.contains("transfer"));
        assert!(core_perp::SETTLING_REASON.contains("still settling"));
    }

    /// The real mandate shape: preset concentration limits, a group leverage limit, and no perp
    /// leverage limit. The group limit binds perps with the same comparison the perp limit would
    /// use, and says which limit it is. With neither limit, perps carry no leverage limit.
    #[tokio::test]
    async fn without_a_perp_limit_the_group_leverage_limit_binds_perps() {
        let settings = settings_one_usdc_safe();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let mut g1 = g1_concentration_20();
        g1.global.caps.max_protocol_concentration_pct = Some(50);
        g1.global.caps.max_group_leverage = Some("2".into());
        g1.global.caps.max_perp_leverage = None;
        let at = |gross_usdc: u64| {
            let mut facts = core_increase(Ok((1_000, 100, 100)));
            facts.perp = Some(Ok(crate::policy::global_eval::PerpFacts {
                gross_after: U256::from(gross_usdc) * U256::from(1_000_000u64),
                equity: 1_000_000_000, // $1,000 of verified Core equity
                block: 7,
                isolated: false,
                isolation_requested_at: 0,
                per_dex: vec![],
            }));
            facts
        };
        // $1,500 open on $1,000 of equity: 1.5x, inside the 2x group limit.
        let (denial, rules, _) =
            global_gate(&ctx, "usdc_safe", &cfg, &g1, &at(1_500), true, true).await;
        assert!(denial.is_none(), "{denial:?}");
        assert!(
            rules
                .iter()
                .any(|r| r == "global.caps.max_perp_leverage.from_group_leverage")
        );
        // $2,500: 2.5x, above it; refused in numbers, naming the limit.
        let (denial, _, _) =
            global_gate(&ctx, "usdc_safe", &cfg, &g1, &at(2_500), true, true).await;
        let denial = denial.unwrap();
        assert_eq!(denial.rule, "global.caps.max_perp_leverage");
        for words in [
            "leverage at 2.50×",
            "your group leverage limit, which also covers perps, is 2.00×",
        ] {
            assert!(denial.explanation.contains(words), "{}", denial.explanation);
        }
        // Exits are never refused by it.
        let (denial, _, _) =
            global_gate(&ctx, "usdc_safe", &cfg, &g1, &at(2_500), false, true).await;
        assert!(denial.is_none());
        // A perp limit, when set, is the one applied and named.
        g1.global.caps.max_perp_leverage = Some("3.00".into());
        let (denial, rules, _) =
            global_gate(&ctx, "usdc_safe", &cfg, &g1, &at(2_500), true, true).await;
        assert!(denial.is_none(), "{denial:?}");
        assert!(!rules.iter().any(|r| r.ends_with("from_group_leverage")));
        g1.global.caps.max_perp_leverage = Some("2.00".into());
        let (denial, _, _) =
            global_gate(&ctx, "usdc_safe", &cfg, &g1, &at(2_500), true, true).await;
        assert!(
            denial
                .unwrap()
                .explanation
                .contains("your perp leverage limit is 2.00×")
        );
        // Neither limit: no leverage limit on perps.
        g1.global.caps.max_perp_leverage = None;
        g1.global.caps.max_group_leverage = None;
        let (denial, _, _) =
            global_gate(&ctx, "usdc_safe", &cfg, &g1, &at(40_000), true, true).await;
        assert!(denial.is_none(), "{denial:?}");
    }

    /// A transfer to the account still settling refuses in one plain sentence, with no conservative counting.
    #[tokio::test]
    async fn a_transfer_still_settling_refuses_the_increase_in_plain_words() {
        let settings = settings_one_usdc_safe();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let g1 = g1_concentration_20();
        let facts = core_increase(Err(core_perp::Gap::Settling));
        let (denial, _, _) = global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        let denial = denial.unwrap();
        assert_eq!(denial.rule, "global.core_exposure.unverifiable");
        assert_eq!(denial.explanation, core_perp::SETTLING_REASON);
        assert!(denial.explanation.contains("still settling"));
        let (denial, _, _) = global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, false, true).await;
        assert!(denial.is_none());
    }

    /// A Safe funded right after its last snapshot, then acted on at once. The tool boundary
    /// re-reads a snapshot whose NAV is not positive; the decision on the re-read snapshot is
    /// allowed within the cap, never unverifiable.
    #[tokio::test]
    async fn funding_after_the_snapshot_then_acting_at_once_is_allowed_within_the_cap() {
        let settings = settings_one_usdc_safe();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let mut g1 = g1_concentration_20();
        g1.global.caps.max_position_concentration_pct = None;
        g1.chains.insert(
            "base".into(),
            crate::policy::global::ChainOverlay {
                max_nav_allocation_pct: Some(100),
                ..Default::default()
            },
        );
        let mut facts = facts_9k_position();
        facts.position_value_after_raw = Some(U256::from(5_000_000u64));
        let snapshot = |nav: &str, ts_unix: i64| crate::indexer::SnapshotRow {
            machine: "usdc_safe".into(),
            block: 1,
            ts_unix,
            nav: nav.into(),
            nav_currency: "USDC".into(),
            positions_json: "[]".into(),
            balances_json: "[]".into(),
            guardrails_json: "{}".into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        };
        let interval = ctx.settings.mcp.poll_interval_s;

        // The snapshot taken before funding: seconds old, NAV zero.
        let taken = chrono::Utc::now().timestamp() - 5;
        ctx.indexer
            .lock()
            .unwrap()
            .insert_snapshot(&snapshot("0.00", taken))
            .unwrap();
        let (denial, _, _) = global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        assert_eq!(
            denial.map(|d| d.rule).as_deref(),
            Some("chains.max_nav_allocation_pct.unverifiable"),
            "acting on the pre-funding snapshot is what the bench hit"
        );

        // Acting now: the tool boundary decides to read the Safe again, although the snapshot is
        // young.
        let now = chrono::Utc::now().timestamp();
        let row = ctx
            .indexer
            .lock()
            .unwrap()
            .latest_snapshot("usdc_safe")
            .unwrap()
            .unwrap();
        assert!(now - row.ts_unix < 3 * interval as i64);
        assert!(
            crate::tools::snapshot_needs_refresh(row.ts_unix, now, interval, &row.nav),
            "a zero-NAV snapshot must be read again before acting"
        );

        // The re-read finds the 20 USDC sent, and the same action is decided again on it.
        ctx.indexer
            .lock()
            .unwrap()
            .insert_snapshot(&snapshot("20.00", now))
            .unwrap();
        let (denial, rules, _) =
            global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        assert!(
            denial.is_none(),
            "funded and within the cap, the action is allowed: {denial:?} (rules: {rules:?})"
        );
        let row = ctx
            .indexer
            .lock()
            .unwrap()
            .latest_snapshot("usdc_safe")
            .unwrap()
            .unwrap();
        assert!(
            !crate::tools::snapshot_needs_refresh(row.ts_unix, now, interval, &row.nav),
            "a funded, recent snapshot is used as is"
        );
    }

    /// The mirror: a genuinely small position (1% of NAV) must not be denied, so the fix is a
    /// correct rescale, not a blanket deny.
    #[tokio::test]
    async fn a_1pct_position_on_a_6dp_safe_is_within_a_20pct_global_cap() {
        let settings = settings_one_usdc_safe();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let g1 = g1_concentration_20();

        let mut facts = facts_9k_position();
        facts.position_value_after_raw = Some(U256::from(100_000_000u64)); // 100 USDC = 1%

        let (denial, _rules, _) =
            global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        assert!(
            denial.is_none(),
            "a 100 USDC position is 1% of a 10,000 NAV and must pass a 20% cap, got: {denial:?}"
        );
    }

    /// A governed Safe with no reading leaves its positions and transfers out of both numerator and
    /// denominator, so the total is unknown and concentration caps deny increases; exits pass.
    #[tokio::test]
    async fn a_governed_safe_without_a_reading_makes_global_nav_unknown() {
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
mainnet = "http://127.0.0.1:1"
[safes.usdc_safe]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
[safes.other_safe]
chain = "mainnet"
safe = "0x2222222222222222222222222222222222222222"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#,
            root = env!("CARGO_MANIFEST_DIR"),
        );
        let settings: crate::settings::Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        seed_nav_10k(&ctx);
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let mut g1 = g1_concentration_20();
        g1.mandate.safes = vec!["usdc_safe".into(), "other_safe".into()];
        let mut facts = facts_9k_position();
        facts.position_value_after_raw = Some(U256::from(100_000_000u64)); // 1%: fits
        let (denial, rules, _) =
            global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        let denial = denial.expect("an unknown total is denied");
        // The only cause is the Safe that was never read: it is named by its network.
        assert_eq!(denial.rule, "global.caps.concentration.nav_unread_safe");
        assert_eq!(
            denial.explanation,
            "Your Safe on Ethereum hasn't been read yet, so the total value of your Safes isn't \
             known and this can't be checked against your limits. Orbit is reading it now; try \
             again in a minute. Exits, repays and deleveraging are not affected."
        );
        let next = denial.remediation.unwrap();
        assert!(
            next.contains("get_portfolio")
                && next.contains("`other_safe`")
                && next.contains("fresh: true"),
            "{next}"
        );
        assert!(
            rules.contains(&"global.nav.unknown_unread:other_safe".to_string()),
            "{rules:?}"
        );
        let (denial, _, _) = global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, false, true).await;
        assert!(denial.is_none(), "exits are never blocked");

        // A governed Safe this computer does not run cannot be read or named here: the total is
        // still unknown, in the existing words.
        g1.mandate.safes.push("not_run_here".into());
        let (denial, _, _) = global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        assert_eq!(
            denial.expect("still denied").rule,
            "global.caps.concentration.nav_unverifiable"
        );
    }

    /// When the refusal for a Safe that was never read is given, a reading of that Safe is under way
    /// in the background, not bounded by the short wait of the write path, so a retry finds it.
    #[tokio::test]
    async fn the_unread_safe_refusal_starts_its_reading_in_the_background() {
        // Accepts and never answers: the reading stays in flight while it is checked.
        let stalled = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", stalled.local_addr().unwrap());
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
mainnet = "{url}"
[safes.usdc_safe]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
[safes.other_safe]
chain = "mainnet"
safe = "0x2222222222222222222222222222222222222222"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#,
            root = env!("CARGO_MANIFEST_DIR"),
        );
        let settings: crate::settings::Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        let mut ctx =
            crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
            "other_safe".to_string(),
            crate::setup::requirements::tests_support::base_lib().await,
        )]));
        seed_nav_10k(&ctx);
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let mut g1 = g1_concentration_20();
        g1.mandate.safes = vec!["usdc_safe".into(), "other_safe".into()];
        let mut facts = facts_9k_position();
        facts.position_value_after_raw = Some(U256::from(100_000_000u64));
        assert!(!crate::owner::first_reading::in_flight(&ctx, "other_safe"));
        let (denial, _, _) = global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, false).await;
        assert_eq!(
            denial.expect("denied").rule,
            "global.caps.concentration.nav_unread_safe"
        );
        assert!(
            crate::owner::first_reading::in_flight(&ctx, "other_safe"),
            "\"Orbit is reading it now\" must be true when it is said"
        );
        // An exit is never refused.
        let (denial, _, _) = global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, false, false).await;
        assert!(denial.is_none());
        drop(stalled);
    }

    /// With no snapshot anywhere in the fleet, a concentration cap cannot be checked, so an
    /// increase is refused; an exit is never affected, and a mandate without such a cap is unchanged.
    #[tokio::test]
    async fn no_snapshot_denies_increases_under_a_concentration_cap() {
        let settings = settings_one_usdc_safe();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        let cfg = ctx.settings.machines["usdc_safe"].clone();
        let mut g1 = g1_concentration_20();
        let facts = facts_9k_position();
        let (denial, rules, _) =
            global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        let denial = denial.expect("an unchecked cap is denied, never skipped");
        // No Safe has been read yet, and every one runs here: the sentence names its network.
        assert_eq!(denial.rule, "global.caps.concentration.nav_unread_safe");
        assert!(
            denial
                .explanation
                .starts_with("Your Safe on Base hasn't been read yet"),
            "{}",
            denial.explanation
        );
        assert_eq!(rules, vec![denial.rule.clone()]);
        let (denial, _, _) = global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, false, true).await;
        assert!(denial.is_none(), "exits are never blocked");

        g1.global.caps.max_position_concentration_pct = None;
        g1.global.caps.max_protocol_concentration_pct = Some(30);
        let (denial, _, _) = global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        assert!(denial.is_some(), "a protocol cap is just as unchecked");

        g1.global.caps.max_protocol_concentration_pct = None;
        let (denial, rules, _) =
            global_gate(&ctx, "usdc_safe", &cfg, &g1, &facts, true, true).await;
        assert!(denial.is_none());
        assert_eq!(
            rules,
            vec!["global.nav.unevaluated_no_snapshot".to_string()]
        );
    }
}

/// On a blank-slate install (no per-chain mandate file anywhere) a signed G1 `[global.review]`
/// governs the review schedule, not a hardcoded default. The engine and the schedule must agree
/// about which document governs.
#[cfg(all(test, feature = "write"))]
mod blank_slate_review_tests {
    use super::*;
    use crate::policy::mandate::{Review, ReviewMode};

    /// One safe whose per-chain mandate path points at a file that does not exist: the blank-slate
    /// condition, independent of the developer's real state dir.
    fn settings_blank_slate(dir: &std::path::Path) -> crate::settings::Settings {
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
[safes.usdc_safe]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
mandate_path = "{nomandate}"
"#,
            root = env!("CARGO_MANIFEST_DIR"),
            nomandate = dir.join("usdc_safe-never-written.toml").display(),
        );
        ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap()
    }

    /// A G1 document with a non-default review rail: an 8h veto window and quiet hours.
    fn g1_with_8h_veto_and_quiet_hours() -> crate::policy::global::GlobalMandate {
        crate::policy::global::parse_global(
            "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"usdc_safe\"]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
             [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"1\"\nabove_daily = \"1\"\n\
             window_s = 28800\nquiet_hours = \"22:00-06:00\"\n",
        )
        .expect("the G1 fixture parses")
    }

    #[tokio::test]
    async fn a_signed_g1_review_window_governs_a_blank_slate_install() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_blank_slate(dir.path());
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx_with_global(
            &settings,
            dir.path().join("mandates").join("global.toml"),
        )
        .await;

        // Blank slate: no per-chain mandate exists.
        assert!(
            ctx.mandates.active_per_chain("usdc_safe", "OPEN").is_none(),
            "precondition: the per-chain slot must be empty on a fresh install"
        );

        ctx.mandates
            .activate_global(&g1_with_8h_veto_and_quiet_hours())
            .expect("the signed G1 activates");

        // The governing review is the signed one (8h + quiet hours), not the 4h/no-quiet-hours default.
        let review: Review =
            governing_review(&ctx, "usdc_safe", "OPEN").expect("G1 governs the review rail");
        assert_eq!(review.mode, ReviewMode::VetoWindow);
        assert_eq!(
            review.window_s, 28_800,
            "the SIGNED 8h window must govern, not the 14400 default"
        );
        assert_eq!(
            review.quiet_hours.as_deref(),
            Some("22:00-06:00"),
            "signed quiet hours must be honored, not dropped to None"
        );

        // And the schedule reflects it: a veto item resolves 8h out (measured with no quiet-hours
        // overlap so the arithmetic is exact), never 14400.
        let now = 1_000_000; // fixed, quiet-hours boundary handled by resolve_after
        let review_no_quiet = Review {
            quiet_hours: None,
            ..review.clone()
        };
        let (resolve_after, _expires) =
            schedule_review(now, ReviewMode::VetoWindow, &review_no_quiet, 0);
        assert_eq!(
            resolve_after,
            Some(now + 28_800),
            "resolve_after must reflect the signed 8h window, not the 4h default"
        );
        assert_ne!(resolve_after, Some(now + 14_400));
    }
}

#[cfg(test)]
mod spend_window_tests {
    use super::{net_spend_window, rows_to_recipient, signed_recipient::Earlier};
    use alloy::primitives::U256;

    fn row_to(
        kind: &str,
        notional: &str,
        ref_id: &str,
        ts: i64,
        recipient: &str,
    ) -> crate::indexer::SpendRow {
        crate::indexer::SpendRow {
            recipient: Some(recipient.into()),
            ..row(kind, notional, ref_id, ts)
        }
    }

    /// The per-recipient window is the same ledger, filtered: charges to the recipient count,
    /// other recipients' and un-addressed deployments do not, and a release (which mirrors its
    /// charge's recipient) nets the recipient's own charge and nothing else.
    #[test]
    fn a_recipient_window_is_the_ledger_filtered_by_recipient() {
        let window_start = 1_000_000i64;
        let r = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045";
        let rows = vec![
            row_to("increase", "300", "to-r-1", window_start + 10, r),
            row_to("increase", "200", "to-r-2", window_start + 20, r),
            row_to(
                "increase",
                "900",
                "to-other",
                window_start + 30,
                "0x0000000000000000000000000000000000000001",
            ),
            row("increase", "5000", "deployment", window_start + 40),
            // to-r-2 dropped: its release carries the same recipient.
            row_to("release", "200", "to-r-2", window_start + 50, r),
        ];
        let charge_ts = |_: &str| Some(window_start + 20);
        // Lower-cased key still matches the checksum text.
        let to = r.to_lowercase().parse().unwrap();
        let (mine, unmatched) = rows_to_recipient(&rows, to, |_| Earlier::Elsewhere);
        assert!(unmatched.is_none());
        assert_eq!(mine.len(), 3, "{mine:?}");
        let (spent, incomplete) = net_spend_window(&mine, charge_ts, window_start);
        assert_eq!(spent, U256::from(300u64));
        assert!(incomplete.is_empty());
        // And the machine window still counts everything.
        let (all, _) = net_spend_window(&rows, charge_ts, window_start);
        assert_eq!(all, U256::from(300 + 900 + 5000u64));
    }

    fn row(kind: &str, notional: &str, ref_id: &str, ts: i64) -> crate::indexer::SpendRow {
        crate::indexer::SpendRow {
            machine: "demo".into(),
            ts_unix: ts,
            kind: kind.into(),
            notional_raw: notional.into(),
            ref_id: ref_id.into(),
            recipient: None,
        }
    }

    /// A release whose charge fell out of the 24h window must not reduce today's counted spend:
    /// netting every in-window release regardless of its charge's age would turn yesterday's
    /// dropped deployment into extra headroom.
    #[test]
    fn a_release_only_cancels_spend_the_window_counted() {
        let window_start = 1_000_000i64;
        // Today's charge of 500 + a release of 300 whose charge is old.
        let rows = vec![
            row("increase", "500", "today", window_start + 100),
            row("release", "300", "yesterday", window_start + 200),
        ];
        // The charge for "yesterday" sits before the window.
        let charge_ts = |ref_id: &str| match ref_id {
            "yesterday" => Some(window_start - 500),
            "today" => Some(window_start + 100),
            _ => None,
        };
        let (spent, incomplete) = net_spend_window(&rows, charge_ts, window_start);
        assert_eq!(
            spent,
            U256::from(500u64),
            "the old charge's release must not subtract"
        );
        assert!(incomplete.is_empty());

        // An in-window charge's release still nets normally.
        let rows = vec![
            row("increase", "500", "today", window_start + 100),
            row("release", "500", "today", window_start + 300),
        ];
        let (spent, incomplete) = net_spend_window(&rows, charge_ts, window_start);
        assert_eq!(spent, U256::ZERO);
        assert!(incomplete.is_empty());
    }

    /// Corrupt and orphaned rows poison the reading instead of silently shrinking (skipped charge)
    /// or inflating (skipped release) it; the engine fails increases closed on the returned reasons.
    #[test]
    fn corrupt_and_orphaned_rows_mark_the_reading_incomplete() {
        let window_start = 0i64;
        let rows = vec![
            row("increase", "not-a-number", "a", 10),
            row("release", "50", "ghost", 20),
            row("increase", "200", "b", 30),
        ];
        let charge_ts = |ref_id: &str| match ref_id {
            "b" => Some(30),
            _ => None, // "ghost" has no charge anywhere
        };
        let (spent, incomplete) = net_spend_window(&rows, charge_ts, window_start);
        assert_eq!(spent, U256::from(200u64), "readable rows still counted");
        assert_eq!(incomplete.len(), 2, "{incomplete:?}");
        assert!(
            incomplete[0].contains("corrupt spend row"),
            "{}",
            incomplete[0]
        );
        assert!(
            incomplete[1].contains("orphaned release"),
            "{}",
            incomplete[1]
        );
    }
}

#[cfg(test)]
mod token_value_tests {
    use super::*;
    #[test]
    fn ordinary_precisions_preserve_the_oracle_units() {
        assert_eq!(
            checked_token_value(
                U256::from(1_250_000u64),
                U256::from(800_000_000_000_000_000u64),
                6
            ),
            Some(U256::from(1_000_000_000_000_000_000u64))
        );
        assert_eq!(
            checked_token_value(
                U256::from(2_000_000_000_000_000_000u64),
                U256::from(3_000_000_000u64),
                18
            ),
            Some(U256::from(6_000_000_000u64))
        );
    }
    #[test]
    fn overflow_invalid_precision_and_zero_price_remain_unpriceable() {
        assert_eq!(
            checked_token_value(U256::from(1u64) << 100, U256::from(1u64) << 156, 6),
            None
        );
        assert_eq!(
            checked_token_value(U256::from(1u64), U256::from(1u64), 255),
            None
        );
        assert_eq!(checked_token_value(U256::from(1u64), U256::ZERO, 6), None);
    }
}

#[cfg(all(test, feature = "write"))]
mod protection_review_tests {
    use super::*;
    use crate::writes::protection_budget::{self, BudgetReview};
    use alloy::{primitives::Bytes, providers::ProviderBuilder, transports::mock::Asserter};

    async fn fixture() -> (tempfile::TempDir, PipelineCtx, BuiltCall, BudgetReview) {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = crate::setup::requirements::tests_support::demo_settings(false);
        settings.state_dir = Some(dir.path().into());
        settings.machines.get_mut("demo").unwrap().chain = "mainnet".into();
        let mut ctx =
            crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        let operator = Address::repeat_byte(3);
        ctx.operator = Some(operator);
        let cfg = ctx.cfg("demo").unwrap();
        let built = BuiltCall {
            to: cfg.module,
            data: Bytes::from(vec![0x11; 80]),
            value: U256::ZERO,
            label: "harvest",
            summary_json: "{}".into(),
            affected_tokens: vec![],
            is_manage_position: false,
            has_real_accounting: false,
        };
        let now = chrono::Utc::now().timestamp();
        let review = BudgetReview {
            operation_id: "watchdog-protection:review-fixture:0".into(),
            machine: "demo".into(),
            safe: cfg.safe,
            module: cfg.module,
            operator,
            chain: cfg.chain.clone(),
            chain_id: 1,
            to: built.to,
            value: built.value,
            calldata_hash: keccak256(&built.data),
            calldata_bytes: built.data.len() as u64,
            gas_price_cap: 20,
            gas_bid: Some(10),
            max_native_fee: U256::from(200_000),
            min_operator_reserve: U256::from(50_000_000),
            issued_at: now,
            expires_at: now + 300,
        };
        (dir, ctx, built, review)
    }
    fn pending(id: &str, mode: &str) -> PendingConfirmation {
        let now = chrono::Utc::now().timestamp();
        PendingConfirmation {
            id: id.into(),
            machine: "demo".into(),
            call_spec_json: "{}".into(),
            summary_json: "{}".into(),
            sim_json: "{}".into(),
            reason: "review".into(),
            initiator: "owner".into(),
            created_unix: now,
            expires_unix: now + 300,
            status: "pending".into(),
            result_json: None,
            mode: mode.into(),
            resolve_after: (mode == "veto_window").then_some(now + 60),
            target: "mainnet".into(),
        }
    }

    fn sent(status: &str) -> ExecutionResult {
        serde_json::from_value(serde_json::json!({
            "idempotency_key": "pc_core", "duplicate": false, "status": status,
            "tx_hash": null, "gas_used": null, "block": null, "decoded_events": [],
            "core_order": {"execution": "enqueued"},
        }))
        .unwrap()
    }

    /// A Hyperliquid move that Hyperliquid hasn't confirmed never reads as done, and never as
    /// failed; a send that didn't execute isn't judged at all.
    #[tokio::test]
    async fn a_move_hyperliquid_has_not_confirmed_is_sent_and_waiting() {
        let (_dir, ctx, _built, _review) = fixture().await;
        let cfg = ctx.cfg("demo").unwrap();
        let call = CallSpec::Raw {
            to: format!("{:#x}", cfg.safe),
            data: "0x".into(),
            value: None,
        };
        let plan = core_transfer::TransferPlan {
            kind: core_transfer::TransferKind::WithdrawToEvm {
                amount_8dp: 500_000_000,
            },
            amount_usdc: "5".into(),
            before: core_transfer::CoreSpot {
                usdc: "20".into(),
                hype: "1".into(),
                observed_at_ms: 1,
            },
            expected_usdc_after: "15".into(),
            perp_before: None,
            expected_perp_usdc_after: None,
            notes: vec![],
        };
        // The practice target reads nothing, so this is a send nobody could confirm.
        let mut r = sent("success");
        let mut row = sent_exec("pc_core", "success");
        row.result_json = serde_json::to_string(&r).unwrap();
        ctx.indexer.lock().unwrap().insert_execution(&row).unwrap();
        let headline = confirm_on_core(
            &ctx,
            "demo",
            cfg,
            &call,
            ExecTarget::Dev,
            Some(&plan),
            &mut r,
        )
        .await;
        assert_eq!(headline, Some(core_transfer::SENT_WAITING_FOR_HYPERLIQUID));
        assert_eq!(
            r.core_transfer.as_ref().unwrap()["execution"],
            "evm_confirmed_core_pending"
        );
        assert!(r.core_order.is_none(), "a withdraw is not an order");
        // Written before the wait, by this step alone: a run cut short in it is recovered as sent
        // and waiting.
        let cut_short = ctx
            .indexer
            .lock()
            .unwrap()
            .sent_review("pc_core")
            .unwrap()
            .unwrap();
        assert_eq!(cut_short.status, "executed");
        let stored: serde_json::Value = serde_json::from_str(&cut_short.result_json).unwrap();
        assert_eq!(
            stored["status"],
            core_transfer::SENT_WAITING_FOR_HYPERLIQUID
        );
        assert_eq!(stored["core_transfer"]["kind"], "withdraw_to_evm");
        let src = include_str!("mod.rs");
        let f = &src[src.find("\nasync fn confirm_on_core(").unwrap()..];
        assert!(
            f.find("persist_core_transfer(ctx, &waiting);").unwrap() < f.find(".await").unwrap()
        );
        for status in ["reverted", "pending", "unknown_broadcast", "dropped"] {
            let mut r = sent(status);
            let headline = confirm_on_core(
                &ctx,
                "demo",
                cfg,
                &call,
                ExecTarget::Dev,
                Some(&plan),
                &mut r,
            )
            .await;
            assert_eq!(headline, None, "{status}");
            assert!(r.core_transfer.is_none(), "{status}");
        }
        // Orbit notes when it moved money between the two: not for a practice run or a send that
        // failed, and already while the outcome is open.
        let noted = || crate::reads::hypercore_holdings::last_move(&ctx.indexer, cfg.safe);
        assert_eq!(noted(), None);
        for (status, moved) in [("reverted", false), ("dropped", false), ("pending", true)] {
            let mut r = sent(status);
            let live = ExecTarget::Mainnet;
            confirm_on_core(&ctx, "demo", cfg, &call, live, Some(&plan), &mut r).await;
            assert_eq!(noted().is_some(), moved, "{status}");
        }
    }

    /// Only a live action that executed is handed to the leftover-stop clean-up, and only once.
    #[tokio::test]
    async fn an_executed_review_is_handed_to_the_stop_clean_up_once() {
        let (_dir, ctx, _built, _review) = fixture().await;
        for (id, target) in [("pc_live", "mainnet"), ("pc_practice", "dev")] {
            let mut p = pending(id, "explicit_approval");
            p.machine = id.into();
            p.target = target.into();
            ctx.indexer.lock().unwrap().insert_pending(&p).unwrap();
        }
        for status in ["reverted", "pending", "unknown_broadcast", "dropped"] {
            note_reviewed_execution(&ctx, "pc_live", &sent(status));
        }
        note_reviewed_execution(&ctx, "pc_practice", &sent("success"));
        let mine = |all: Vec<(String, u64)>| {
            all.into_iter()
                .filter(|(m, _)| m.starts_with("pc_"))
                .map(|(m, _)| m)
                .collect::<Vec<_>>()
        };
        assert!(mine(take_reviewed_executions()).is_empty());
        note_reviewed_execution(&ctx, "pc_live", &sent("success"));
        assert_eq!(mine(take_reviewed_executions()), ["pc_live"]);
        assert!(mine(take_reviewed_executions()).is_empty());
    }

    /// A send that shows only in the operations ledger, as before its receipt.
    fn sent_op(id: &str, status: &str, tx: Option<&str>) -> crate::indexer::store::OperationRow {
        crate::indexer::store::OperationRow {
            id: id.into(),
            machine: id.into(),
            kind: "execute".into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: tx.map(Into::into),
            detail_json: "{}".into(),
            created_unix: 1,
            updated_unix: 1,
        }
    }

    /// A finished send, as `run_execute` records it.
    fn sent_exec(id: &str, status: &str) -> crate::indexer::ExecutionRow {
        let mut result = sent(status);
        result.idempotency_key = id.into();
        result.tx_hash = Some("0xab".into());
        crate::indexer::ExecutionRow {
            idempotency_key: id.into(),
            machine: id.into(),
            initiator: "owner".into(),
            sim_receipt_id: "sim".into(),
            tx_hash: Some("0xab".into()),
            status: status.into(),
            gas_used: None,
            block: None,
            decoded_events_json: "[]".into(),
            result_json: serde_json::to_string(&result).unwrap(),
            ts_unix: 1,
            policy_json: None,
        }
    }

    fn live_review(ctx: &PipelineCtx, id: &str) {
        let mut p = pending(id, "explicit_approval");
        // Its own name, so the shared clean-up list shows whose entry it is. No such wallet is
        // configured: a run that got past the ledger check would fail and give the review back.
        p.machine = id.into();
        ctx.indexer.lock().unwrap().insert_pending(&p).unwrap();
    }

    fn review_of(ctx: &PipelineCtx, id: &str) -> PendingConfirmation {
        ctx.indexer
            .lock()
            .unwrap()
            .get_pending(id)
            .unwrap()
            .unwrap()
    }

    fn cleaned_up(id: &str) -> usize {
        let mut list = REVIEWED_EXECUTED.lock().unwrap_or_else(|e| e.into_inner());
        let before = list.len();
        list.retain(|(m, _)| m != id);
        before - list.len()
    }

    /// Stopped between the send and the review's final status, then started again: the review
    /// takes the send's status. Neither Approve nor Reject changes it, and nothing is sent again.
    #[tokio::test]
    async fn a_review_cut_short_after_its_send_is_never_approvable_or_rejectable_again() {
        let (_dir, ctx, _built, _review) = fixture().await;
        let id = "pc_cut_short";
        live_review(&ctx, id);
        {
            let store = ctx.indexer.lock().unwrap();
            assert!(store.claim_pending(id, 1_000).unwrap());
            store.insert_execution(&sent_exec(id, "success")).unwrap();
            let changed = store.sweep_stranded_executing(1_000, 1_100).unwrap();
            assert_eq!(changed.len(), 1);
            assert_eq!(changed[0].status, "executed");
        }
        let e = run_confirmed(&ctx, id, &ReviewResolution::owner_page("approved"))
            .await
            .unwrap_err();
        assert!(e.to_string().contains("not approvable"), "{e}");
        assert!(
            !ctx.indexer
                .lock()
                .unwrap()
                .object_pending(id, None)
                .unwrap()
        );
        let p = review_of(&ctx, id);
        assert_eq!(p.status, "executed");
        assert!(p.result_json.unwrap().contains("0xab"));
    }

    /// The same review put back to waiting before this check existed (or a practice one, which the
    /// sweep can't look up): Approve finds the send first, before the wallet is even looked at, so
    /// an amount that no longer fits the balance is never judged.
    #[tokio::test]
    async fn an_approval_finds_the_earlier_send_before_anything_can_refuse_it() {
        let (_dir, ctx, _built, _review) = fixture().await;
        for (id, status, ends) in [
            ("pc_again_ok", "success", "executed"),
            ("pc_again_rev", "reverted", "failed"),
            ("pc_again_drop", "dropped", "dropped"),
            ("pc_again_pend", "pending", "broadcast_pending"),
            ("pc_again_unk", "unknown_broadcast", "unresolved"),
        ] {
            live_review(&ctx, id);
            ctx.indexer
                .lock()
                .unwrap()
                .insert_execution(&sent_exec(id, status))
                .unwrap();
            let r = run_confirmed(&ctx, id, &ReviewResolution::owner_page("approved"))
                .await
                .unwrap();
            assert!(r.duplicate, "{id}: the first send's answer");
            assert_eq!(r.status, status);
            assert_eq!(review_of(&ctx, id).status, ends);
            assert_eq!(cleaned_up(id), usize::from(status == "success"), "{id}");
            assert!(
                !ctx.indexer
                    .lock()
                    .unwrap()
                    .object_pending(id, None)
                    .unwrap()
            );
        }
        // Only the operations row knows of the send.
        let id = "pc_again_op";
        live_review(&ctx, id);
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&sent_op(id, "pending", Some("0xcd")))
            .unwrap();
        let e = run_confirmed(&ctx, id, &ReviewResolution::owner_page("approved"))
            .await
            .unwrap_err();
        assert!(matches!(e, Error::BroadcastUnknown(_)), "{e}");
        assert!(e.to_string().contains("0xcd"), "{e}");
        assert_eq!(review_of(&ctx, id).status, "unresolved");
    }

    /// A practice review waits in the live store and its send is in the practice one.
    #[tokio::test]
    async fn a_practice_review_is_looked_up_in_the_practice_ledger() {
        let (_dir, mut ctx, _built, _review) = fixture().await;
        let mut settings = ctx.settings.clone();
        settings.mcp.dev_mode = true;
        ctx.settings = settings;
        let id = "pc_practice_sent";
        let mut p = pending(id, "explicit_approval");
        p.machine = id.into();
        p.target = "dev".into();
        ctx.indexer.lock().unwrap().insert_pending(&p).unwrap();
        ctx.for_run(crate::writes::RunOn::Fork)
            .unwrap()
            .indexer
            .lock()
            .unwrap()
            .insert_execution(&sent_exec(id, "success"))
            .unwrap();
        let r = run_confirmed(&ctx, id, &ReviewResolution::owner_page("approved"))
            .await
            .unwrap();
        assert!(r.duplicate);
        assert_eq!(review_of(&ctx, id).status, "executed");
        assert_eq!(cleaned_up(id), 0, "practice orders have no live stops");
    }

    /// A ledger that can't be read never lets the review wait again or be rejected.
    #[tokio::test]
    async fn an_unreadable_ledger_keeps_the_review_claimed() {
        for (table, damage) in [
            ("executions", "UPDATE executions SET sim_receipt_id = x'00'"),
            ("operations", "UPDATE operations SET reason = x'00'"),
        ] {
            let (_dir, ctx, _built, _review) = fixture().await;
            let id = "pc_unreadable";
            live_review(&ctx, id);
            {
                let store = ctx.indexer.lock().unwrap();
                if table == "executions" {
                    store.insert_execution(&sent_exec(id, "success")).unwrap();
                } else {
                    store
                        .record_operation(&sent_op(id, "pending", Some("0xcd")))
                        .unwrap();
                }
                store.run_sql_for_tests(damage);
            }
            let e = run_confirmed(&ctx, id, &ReviewResolution::owner_page("approved"))
                .await
                .unwrap_err();
            assert!(matches!(e, Error::BroadcastUnknown(_)), "{table}: {e}");
            assert!(e.to_string().contains("may have gone through"), "{e}");
            assert_eq!(review_of(&ctx, id).status, "executing", "{table}");
            let store = ctx.indexer.lock().unwrap();
            assert!(!store.object_pending(id, None).unwrap(), "{table}");
        }
    }

    /// A run that fails after the claim and before the send gives the review back: it waits again,
    /// can be rejected, and one that runs by itself isn't due again at once.
    #[tokio::test]
    async fn a_run_that_fails_before_the_send_gives_the_review_back() {
        for mode in ["explicit_approval", "veto_window"] {
            let (_dir, ctx, _built, _review) = fixture().await;
            let id = format!("pc_{mode}");
            let mut p = pending(&id, mode);
            // The fixture loads no packages for this wallet, so the run stops right after the claim.
            p.resolve_after = p.resolve_after.map(|_| p.created_unix);
            ctx.indexer.lock().unwrap().insert_pending(&p).unwrap();
            let resolution = if mode == "veto_window" {
                ReviewResolution::veto_elapsed()
            } else {
                ReviewResolution::owner_page("approved")
            };
            let e = run_confirmed(&ctx, &id, &resolution).await.unwrap_err();
            assert!(e.to_string().contains("unknown machine"), "{e}");
            let store = ctx.indexer.lock().unwrap();
            assert_eq!(store.get_pending(&id).unwrap().unwrap().status, "pending");
            let now = chrono::Utc::now().timestamp();
            assert!(store.due_veto_reviews(now).unwrap().is_empty(), "{mode}");
            assert!(store.object_pending(&id, None).unwrap(), "{mode}");
        }
    }

    #[tokio::test]
    async fn protected_explicit_and_veto_review_keep_original_budget_at_send() {
        for mode in ["explicit_approval", "veto_window"] {
            let (dir, ctx, built, review) = fixture().await;
            let cfg = ctx.cfg("demo").unwrap();
            protection_budget::register(dir.path(), &review).unwrap();
            let core = confirmed_core(&review.operation_id, "sim".into(), ExecTarget::Mainnet);
            let id = pending_review_id(&ctx, "demo", cfg, &built, &core, "pc_unrestricted".into())
                .unwrap();
            assert_eq!(id, review.operation_id);
            let (saved, inserted) =
                preserve_pending_review(&ctx.indexer, pending(&id, mode), true).unwrap();
            assert!(inserted);
            assert_eq!(saved.mode, mode);
            // The same constructor is used by run_confirmed for both owner and automatic veto resolution.
            // Its key must reach the fee boundary.
            let approved = confirmed_core(&saved.id, "fresh-sim".into(), ExecTarget::Mainnet);
            let rpc = Asserter::new();
            rpc.push_success(&"0x1");
            rpc.push_success(&"0xa");
            rpc.push_success(&"0xde0b6b3a7640000");
            let provider = ProviderBuilder::new().connect_mocked_client(rpc);
            let enforced = protection_budget::enforce(
                dir.path(),
                &approved.idempotency_key,
                "demo",
                cfg,
                review.operator,
                &built,
                1_000,
                &provider,
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(enforced.operation_id, review.operation_id);
            assert_eq!(Some(enforced.gas_price), review.gas_bid);
            // Approval-time auto-requote cannot escape the exact calldata hash.
            let mut changed = built.clone();
            changed.data = Bytes::from(vec![0x22; 80]);
            assert!(
                protection_budget::enforce(
                    dir.path(),
                    &approved.idempotency_key,
                    "demo",
                    cfg,
                    review.operator,
                    &changed,
                    1_000,
                    &provider
                )
                .await
                .is_err()
            );
        }
    }

    #[tokio::test]
    async fn protected_review_missing_budget_refuses_queue_and_both_approval_modes() {
        for (mode, resolution) in [
            (
                "explicit_approval",
                ReviewResolution::owner_page("approved"),
            ),
            ("veto_window", ReviewResolution::veto_elapsed()),
        ] {
            let (dir, ctx, built, review) = fixture().await;
            let core = confirmed_core(&review.operation_id, "sim".into(), ExecTarget::Mainnet);
            assert!(
                pending_review_id(
                    &ctx,
                    "demo",
                    ctx.cfg("demo").unwrap(),
                    &built,
                    &core,
                    "pc_fallback".into()
                )
                .is_err()
            );
            preserve_pending_review(&ctx.indexer, pending(&review.operation_id, mode), true)
                .unwrap();
            let error = run_confirmed(&ctx, &review.operation_id, &resolution)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("budget"), "{error}");
            assert_eq!(
                ctx.indexer
                    .lock()
                    .unwrap()
                    .get_pending(&review.operation_id)
                    .unwrap()
                    .unwrap()
                    .status,
                "pending"
            );
            assert!(
                ctx.indexer
                    .lock()
                    .unwrap()
                    .get_operation(&review.operation_id)
                    .unwrap()
                    .is_none()
            );
            assert!(!dir.path().join("protection-budgets").exists());
        }
    }

    #[tokio::test]
    async fn protected_review_requeue_preserves_claimed_terminal_and_original_schedule() {
        let (_dir, ctx, _built, review) = fixture().await;
        let first = pending(&review.operation_id, "veto_window");
        let original_expiry = first.expires_unix;
        let original_timer = first.resolve_after;
        preserve_pending_review(&ctx.indexer, first, true).unwrap();
        for status in [
            "pending",
            "executing",
            "executed",
            "failed",
            "expired",
            "rejected",
            "dropped",
        ] {
            ctx.indexer
                .lock()
                .unwrap()
                .set_pending_status(&review.operation_id, status, Some("saved-result"))
                .unwrap();
            let mut retry = pending(&review.operation_id, "explicit_approval");
            retry.expires_unix += 500;
            let (saved, inserted) = preserve_pending_review(&ctx.indexer, retry, true).unwrap();
            assert!(!inserted);
            assert_eq!(saved.status, status);
            assert_eq!(saved.expires_unix, original_expiry);
            assert_eq!(saved.resolve_after, original_timer);
            assert_eq!(saved.mode, "veto_window");
            assert_eq!(saved.result_json.as_deref(), Some("saved-result"));
        }
        for changed in 0..3 {
            let mut wrong = pending(&review.operation_id, "veto_window");
            match changed {
                0 => wrong.machine = "other".into(),
                1 => wrong.call_spec_json = "different".into(),
                _ => wrong.target = "dev".into(),
            };
            assert!(preserve_pending_review(&ctx.indexer, wrong, true).is_err());
        }
    }

    #[tokio::test]
    async fn protected_review_scope_and_expiry_refuse_while_ordinary_review_is_unchanged() {
        let (dir, ctx, built, mut review) = fixture().await;
        let cfg = ctx.cfg("demo").unwrap();
        let ordinary = confirmed_core("ordinary-operation", "sim".into(), ExecTarget::Mainnet);
        assert_eq!(
            pending_review_id(&ctx, "demo", cfg, &built, &ordinary, "pc_new".into()).unwrap(),
            "pc_new"
        );
        review.issued_at -= 500;
        review.expires_at -= 500;
        protection_budget::register(dir.path(), &review).unwrap();
        let core = confirmed_core(&review.operation_id, "sim".into(), ExecTarget::Mainnet);
        assert!(pending_review_id(&ctx, "demo", cfg, &built, &core, "pc_fallback".into()).is_err());
        assert!(
            protection_budget::validate_for_approval(
                dir.path(),
                &review.operation_id,
                "demo",
                cfg,
                review.operator
            )
            .is_err()
        );
        review.operation_id.push_str(":fresh");
        review.issued_at = chrono::Utc::now().timestamp();
        review.expires_at = review.issued_at + 300;
        protection_budget::register(dir.path(), &review).unwrap();
        protection_budget::validate_for_approval(
            dir.path(),
            &review.operation_id,
            "demo",
            cfg,
            review.operator,
        )
        .unwrap();
        assert!(
            protection_budget::validate_for_approval(
                dir.path(),
                &review.operation_id,
                "other",
                cfg,
                review.operator
            )
            .is_err()
        );
        assert!(
            protection_budget::validate_for_approval(
                dir.path(),
                &review.operation_id,
                "demo",
                cfg,
                Address::repeat_byte(4)
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod zz_acceptance_r28_05_numerator;

#[cfg(all(test, feature = "write"))]
mod zz_acceptance_r28_09;

#[cfg(all(test, feature = "write"))]
mod zz_acceptance_r28_10;

/// A re-quote is fetched data, checked against the expired quote's question before it becomes
/// an order. The router is the module's registration (read here from a local RPC), so the only
/// refusal left to the validator is a token or amount other than the one asked for.
#[cfg(test)]
mod fetched_quote_validation_tests {
    use super::*;
    use crate::chain::ProvidersExt;
    use alloy::{
        primitives::{Address, Bytes, U256, keccak256},
        sol_types::SolValue,
    };
    use serde_json::{Value, json};
    use std::sync::Arc;

    const ROUTER: Address = Address::repeat_byte(0x77);

    fn asked() -> crate::quotes::Quote {
        crate::quotes::Quote {
            adapter: "fake",
            input_token: Address::repeat_byte(0xa1),
            output_token: Address::repeat_byte(0xb2),
            input_amount: U256::from(100u64),
            expected_out: U256::from(1_000u64),
            min_out: U256::from(995u64),
            data: Bytes::from(vec![0xab; 4]),
            execution_target: ROUTER,
            approval_target: ROUTER,
            price_impact_pct: None,
            valid_hint_s: 30,
            slippage_bps: 50,
        }
    }

    /// Answers every re-quote with `asked()` bent by the function.
    struct Bent(fn(&mut crate::quotes::Quote));
    #[async_trait::async_trait]
    impl crate::quotes::QuoteAdapter for Bent {
        fn name(&self) -> &'static str {
            "fake"
        }
        async fn quote(
            &self,
            _req: &crate::quotes::QuoteRequest<'_>,
        ) -> makinax::ext::Result<crate::quotes::Quote> {
            let mut q = asked();
            (self.0)(&mut q);
            Ok(q)
        }
    }

    /// `getSwapperTargets(_)` = (ROUTER, ROUTER); anything else is a JSON-RPC error, which the
    /// caller under test surfaces.
    async fn rpc(axum::Json(req): axum::Json<Value>) -> axum::Json<Value> {
        let unexpected = |what: String| {
            axum::Json(json!({
                "jsonrpc": "2.0",
                "id": req["id"],
                "error": {"code": -32601, "message": format!("unexpected RPC in fixture: {what}")},
            }))
        };
        let result = match req["method"].as_str().unwrap_or_default() {
            "eth_chainId" => json!("0x1"),
            "eth_blockNumber" => json!("0x10"),
            "eth_call" => {
                let input = req["params"][0]["input"]
                    .as_str()
                    .or_else(|| req["params"][0]["data"].as_str())
                    .and_then(|s| s.parse::<Bytes>().ok())
                    .unwrap_or_default();
                if input.len() < 4 || input[..4] != keccak256("getSwapperTargets(uint16)")[..4] {
                    return unexpected(format!("eth_call {input}"));
                }
                json!(Bytes::from((ROUTER, ROUTER).abi_encode()))
            }
            other => return unexpected(other.to_string()),
        };
        axum::Json(json!({"jsonrpc": "2.0", "id": req["id"], "result": result}))
    }

    async fn resolve_requoted(
        bend: fn(&mut crate::quotes::Quote),
    ) -> (Result<ResolvedCall>, tokio::task::JoinHandle<()>) {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let mut ctx = service.pipeline_snapshot();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new().route("/", axum::routing::post(rpc)),
            )
            .await
            .unwrap();
        });
        ctx.settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(url));
        ctx.settings
            .machines
            .get_mut("demo")
            .unwrap()
            .swappers
            .insert("fake".into(), 1);
        ctx.providers = crate::chain::Providers::from_settings(&ctx.settings)
            .await
            .unwrap();
        // TTL 0: the stored quote is stale at once, so resolve re-quotes.
        ctx.quotes = Arc::new(crate::quotes::QuoteStore::new(0));
        ctx.adapters = vec![Arc::new(Bent(bend))];
        let id = ctx.quotes.put("demo", asked());
        let cfg = ctx.cfg("demo").unwrap().clone();
        let out = resolve_call(
            &ctx,
            "demo",
            &cfg,
            &CallSpec::Swap {
                quote_id: Some(id),
                order: None,
            },
        )
        .await;
        (out, server)
    }

    /// The approval-time re-quote guard in `run_confirmed`.
    #[test]
    fn a_requote_must_answer_the_approved_question() {
        let q = asked();
        let req = crate::quotes::QuoteRequest {
            chain: "mainnet",
            input_token: q.input_token,
            output_token: q.output_token,
            input_amount: q.input_amount,
            slippage_bps: 50,
            module: Address::repeat_byte(2),
        };
        check_requote_answers(&req, &q).unwrap();

        let other_token = crate::quotes::Quote {
            output_token: Address::repeat_byte(0xee),
            ..asked()
        };
        let e = check_requote_answers(&req, &other_token).unwrap_err();
        assert!(matches!(e, Error::InvalidParams(_)), "{e:?}");
        assert_eq!(
            e.to_string(),
            Error::InvalidParams(format!(
                "output_token: expected {}, got {}",
                Address::repeat_byte(0xb2),
                Address::repeat_byte(0xee)
            ))
            .to_string()
        );

        let other_amount = crate::quotes::Quote {
            input_amount: U256::from(99u64),
            ..asked()
        };
        let e = check_requote_answers(&req, &other_amount).unwrap_err();
        assert_eq!(
            e.to_string(),
            Error::InvalidParams("input_amount: expected 100, got 99".into()).to_string()
        );
    }

    #[tokio::test]
    async fn a_requote_for_the_asked_question_resolves() {
        let (out, server) = resolve_requoted(|q| q.min_out = U256::from(990u64)).await;
        server.abort();
        let resolved = out.expect("same tokens and amount, registered router");
        assert!(resolved.requote.is_some(), "the re-quote is recorded");
        let CallSpec::Swap {
            order: Some(order), ..
        } = resolved.call
        else {
            panic!("no order")
        };
        assert_eq!(order.min_output_amount, "990");
    }

    #[tokio::test]
    async fn a_requote_for_another_amount_or_token_is_refused() {
        let (out, server) = resolve_requoted(|q| q.input_amount = U256::from(101u64)).await;
        server.abort();
        assert_eq!(
            out.unwrap_err().to_string(),
            Error::InvalidParams("input_amount: expected 100, got 101".into()).to_string()
        );
        let (out, server) = resolve_requoted(|q| q.output_token = Address::repeat_byte(0xee)).await;
        server.abort();
        let text = out.unwrap_err().to_string();
        assert!(
            text.contains(&format!(
                "output_token: expected {}, got {}",
                Address::repeat_byte(0xb2),
                Address::repeat_byte(0xee)
            )),
            "{text}"
        );
    }
}

#[cfg(test)]
mod review_hint_tests;

#[cfg(test)]
mod failed_step_tests;

#[cfg(test)]
mod stale_reason_tests {
    use crate::policy::global_eval::{NavBasis, StaleSafe};

    /// The refusal's reason comes from the Safe's last failed read; a Safe with no recorded failure
    /// keeps none; other bases pass.
    #[test]
    fn a_stale_safe_is_named_with_its_last_failure() {
        crate::portfolio::note_refresh_failure(
            "m5-stale-a",
            "its network connection couldn't read the Safe's past activity".into(),
        );
        crate::portfolio::clear_refresh_failure("m5-stale-b");
        let stale = |safe: &str| StaleSafe {
            safe: safe.into(),
            chain: "base".into(),
            saved: "17 Oct 2026, 14:06 UTC".into(),
            why: None,
        };
        let NavBasis::Unconfirmed { stale } = super::with_stale_reasons(NavBasis::Unconfirmed {
            stale: vec![stale("m5-stale-a"), stale("m5-stale-b")],
        }) else {
            panic!("basis kept")
        };
        assert_eq!(
            stale[0].why.as_deref(),
            Some("its network connection couldn't read the Safe's past activity")
        );
        assert_eq!(stale[1].why, None);
        assert_eq!(
            super::with_stale_reasons(NavBasis::Conservative),
            NavBasis::Conservative
        );
        crate::portfolio::clear_refresh_failure("m5-stale-a");
    }
}

#[cfg(test)]
#[path = "facts_reference_tests.rs"]
mod facts_reference_tests;

#[cfg(all(test, feature = "write"))]
#[path = "coverage_display_tests.rs"]
mod coverage_display_tests;

#[cfg(test)]
#[path = "nav_confirmed_tests.rs"]
mod nav_confirmed_tests;

/// The plain-words refusal for a decoded module error Orbit words. The position is named by its
/// governing curator's label; the leg comes from the action's direction (a declared exit
/// request or a decrease is a withdrawal, an increase a deposit). `None` when Orbit does not
/// word this error. Production goes through [`explain_failed_step`], which also annotates.
///
/// Test-only, so it sits after the production code: the source-scan guards in this file read
/// everything before the first `#[cfg(test)]` as production.
#[cfg(test)]
pub(crate) fn module_refusal(
    ctx: &PipelineCtx,
    machine: &str,
    call: &CallSpec,
    err: Option<&crate::writes::DecodedError>,
) -> Option<crate::refusals::Refusal> {
    refusal_from(&failed_step_facts(ctx, machine, call), err?)
}

#[cfg(test)]
mod g1_contributor_tests {
    use super::g1_contributor;
    use crate::policy::g1_runtime::aggregate_spend;
    use alloy::primitives::U256;
    use std::collections::BTreeMap;

    /// An idle governed Safe with no snapshot (its balances couldn't be read) does not make the
    /// fleet total unknown: it spent nothing, and zero needs no scale. The busy Safe's spend still counts in full.
    #[test]
    fn an_idle_safe_without_a_scale_counts_as_zero_and_blocks_nothing() {
        let idle = g1_contributor("mainnet-safe", U256::ZERO, None).expect("zero needs no scale");
        let busy = g1_contributor("base-safe", U256::from(12_500_000u64), Some(6)).unwrap();
        let g = aggregate_spend(&[idle, busy], &BTreeMap::new(), Vec::new());
        assert!(!g.is_incomplete(), "{g:?}");
        assert_eq!(g.per_safe[0].1, "0.00");
        assert_eq!(
            g.spent_24h,
            aggregate_spend(
                &[g1_contributor("base-safe", U256::from(12_500_000u64), Some(6)).unwrap()],
                &BTreeMap::new(),
                Vec::new(),
            )
            .spent_24h
        );
    }

    /// A Safe that did spend and has no scale still fails closed: its spend can't be converted, so
    /// the total is incomplete and increases pause.
    #[test]
    fn a_safe_that_spent_without_a_scale_still_fails_closed() {
        let why = g1_contributor("mainnet-safe", U256::from(1u64), None).unwrap_err();
        assert!(why.contains("mainnet-safe"), "{why}");
        assert!(why.contains("no accounting scale"), "{why}");
        let g = aggregate_spend(&[], &BTreeMap::new(), vec![why]);
        assert!(g.is_incomplete());
    }
}

#[cfg(test)]
#[path = "bridge_destination_tests.rs"]
mod bridge_destination_tests;

#[cfg(all(test, feature = "write"))]
#[path = "across_off_tests.rs"]
mod across_off_tests;

#[cfg(all(test, feature = "write"))]
#[path = "harvest_swap_orders_tests.rs"]
mod harvest_swap_orders_tests;

#[cfg(test)]
#[path = "cadence_scope_tests.rs"]
mod cadence_scope_tests;
#[cfg(test)]
mod day_room_tests;

pub mod check_move;

#[cfg(test)]
#[path = "no_market_data_warning_tests.rs"]
mod no_market_data_warning_tests;

#[cfg(test)]
#[path = "borrow_limit_tests.rs"]
mod borrow_limit_tests;

#[cfg(test)]
#[path = "future_size_tests.rs"]
mod future_size_tests;

#[cfg(all(test, feature = "write"))]
#[path = "core_order_ledger_tests.rs"]
mod core_order_ledger_tests;

#[cfg(all(test, feature = "write"))]
mod reviewed_send_tests {
    use super::*;

    /// Packages' OO-provisional: a send whose own answer was lost has only its operation row. What
    /// it sent goes there (its probe kept), the order check lists it as a provisional send, and
    /// once the operation settles never broadcast it lists nothing (the claim is dropped).
    #[test]
    fn a_lost_answer_send_claims_its_order_provisionally_from_its_operation() {
        use crate::indexer::store::OperationRow;
        use crate::reliability::status as st;
        let store = IndexerStore::open(std::path::Path::new(":memory:")).unwrap();
        let probe = serde_json::json!({"broadcast_probe": {"from": format!("{:#x}", Address::repeat_byte(1)), "chain": "hyperevm", "nonce": 7}});
        let row = OperationRow {
            id: "OOprov-1".into(),
            machine: "m".into(),
            kind: "core_order".into(),
            status: st::SEND_UNCONFIRMED.into(),
            reason_code: Some("send_response_lost".into()),
            reason: None,
            remediation: None,
            tx_hash: None,
            detail_json: probe.to_string(),
            created_unix: 100,
            updated_unix: 100,
        };
        store.record_operation(&row).unwrap();
        let sent = serde_json::json!({"order": {"cloid": "0x0000000000000000000000000000004d", "asset": 3,
            "is_buy": true, "sz_wire": "10000000", "limit_px_wire": "300000000000"}, "sent_from_ms": 99_000});
        assert!(note_lost_answer_order(&store, "OOprov-1", sent.clone()));
        let ops = store
            .operations_page(crate::indexer::store::OperationQuery {
                machine: Some("m"),
                status: None,
                since: 0,
                before: None,
                limit: 10,
                incomplete_only: false,
            })
            .unwrap();
        assert!(
            crate::reliability::parse_broadcast_probe(&ops[0].detail_json).is_some(),
            "probe kept"
        );
        let sends = crate::hl_monitor::operation_sends(&ops, &[]);
        assert_eq!(sends.len(), 1);
        assert_eq!(
            (
                sends[0].cloid,
                sends[0].asset,
                sends[0].provisional,
                sends[0].sent_from_ms,
                sends[0].block
            ),
            (0x4d, 3, true, Some(99_000), None)
        );
        // An execution row under the same key wins.
        assert!(crate::hl_monitor::operation_sends(&ops, &sends).is_empty());
        // Settled never broadcast: nothing listed, and nothing more is noted.
        store
            .record_operation(&OperationRow {
                status: st::NEVER_BROADCAST.into(),
                ..ops[0].clone()
            })
            .unwrap();
        let ops = store
            .operations_page(crate::indexer::store::OperationQuery {
                machine: Some("m"),
                status: None,
                since: 0,
                before: None,
                limit: 10,
                incomplete_only: false,
            })
            .unwrap();
        assert!(crate::hl_monitor::operation_sends(&ops, &[]).is_empty());
        assert!(!note_lost_answer_order(&store, "OOprov-1", sent));
        // The nonce probe's wait and a used slot with no hash stay open.
        for s in [st::PENDING, st::MANUAL_CHECK_REQUIRED] {
            assert!(lost_answer_status(s));
        }
    }

    #[test]
    fn only_a_reading_refusal_keeps_the_review_and_only_twice() {
        let stale = "global.caps.concentration.nav_stale_safe";
        let unread = format!(
            "chains.max_nav_allocation_pct.{}",
            crate::policy::global_eval::NAV_UNREAD_SAFE
        );
        assert_eq!(keep_for_reading(stale, None), Some(1));
        assert_eq!(
            keep_for_reading(&unread, Some(r#"{"kept_for_reading":1}"#)),
            Some(2)
        );
        assert_eq!(
            keep_for_reading(stale, Some(r#"{"kept_for_reading":2}"#)),
            None,
            "the bound ends it"
        );
        // The breaker's unread value is a reading refusal (Packages' RVR, default profile);
        // a value read as zero or below is not.
        assert_eq!(
            keep_for_reading("circuit_breaker.nav_unknown.nav_unread_safe", None),
            Some(1)
        );
        assert_eq!(keep_for_reading("circuit_breaker.nav_unknown", None), None);
        // A refusal at the recheck about the action itself still ends the review as failed.
        assert_eq!(keep_for_reading("global.caps.daily_spend", None), None);
        assert_eq!(
            keep_for_reading("chains.max_nav_allocation_pct", None),
            None
        );
    }

    #[test]
    fn an_unknown_send_leaves_the_review_unresolved_and_anything_else_failed() {
        assert_eq!(
            review_status_after_error(&Error::BroadcastUnknown("x".into())),
            ("unresolved", "ReviewUnresolved")
        );
        // Signed, then refused for want of gas: it may still arrive.
        let refused = Error::SendRefusedForGas {
            chain: "base".into(),
            have_wei: "1".into(),
            need_wei: "2".into(),
            idempotency_key: "pc_gas".into(),
        };
        assert_eq!(
            review_status_after_error(&refused),
            ("unresolved", "ReviewUnresolved")
        );
        // Not signed: nothing was sent.
        assert_eq!(
            review_status_after_error(&Error::OperatorGasShort {
                chain: "base".into(),
                have_wei: "1".into(),
                need_wei: "2".into(),
            }),
            ("failed", "ReviewFailed")
        );
        assert_eq!(
            review_status_after_error(&Error::InvalidParams("x".into())),
            ("failed", "ReviewFailed")
        );
    }

    #[test]
    fn a_refresh_that_records_nothing_is_a_failed_read() {
        assert_eq!(
            reading_refresh_of(&serde_json::json!([{"safe":"a","snapshot":"not_recorded"}])),
            ReadingRefresh::Failed
        );
        assert_eq!(
            reading_refresh_of(&serde_json::json!([])),
            ReadingRefresh::Failed
        );
        assert_eq!(
            reading_refresh_of(&serde_json::json!([{"safe":"a","snapshot":"recorded"}])),
            ReadingRefresh::Read
        );
    }

    /// The recheck's two refusal arms and the execution arm, as written: a reading refusal is kept
    /// (pending, ReviewKept), every other refusal ends failed, an unknown send is unresolved.
    #[test]
    fn the_review_exits_are_wired() {
        let src = include_str!("mod.rs");
        let body = &src[src.find("async fn run_confirmed_inner(").unwrap()..];
        let body = &body[..body.find("\nfn ").unwrap_or(body.len())];
        assert!(body.contains(
            "if let Some(kept) = keep_for_reading(rule, pending.result_json.as_deref())"
        ));
        assert!(body.contains(
            r#"guard.set_pending_status(pending_id, "pending", Some(&note.to_string()))?;"#
        ));
        assert!(
            body.contains(r#"guard.set_pending_status(pending_id, "failed", Some(explanation))?;"#)
        );
        assert!(body.contains("let (status, kind) = if may_be_out {"));
        assert!(body.contains("review_status_after_error(e)"));
        assert!(
            body.contains(
                "let _refresh = refresh_acting_reading(ctx, &machine, &cfg.chain).await;"
            )
        );
    }
}
