//! Consumer A of the loss circuit breaker: the policy engine's
//! plumbing. Records an oracle-priced loss observation after every
//! successful execution, evaluates the shared detection core on every
//! policy check, and keeps the trip/escalation/reset bookkeeping.
//!
//! The watchdog (consumer B) runs the same core over chain data alone; nothing
//! here is load-bearing for it.

use std::sync::Mutex;

use alloy::primitives::U256;

use crate::{
    chain::{
        module::{IERC20, IMakinaXModule},
        position_value::{CountedFlows, Unpriced},
    },
    error::{Error, Result},
    indexer::{BleedObsRow, BreakerTripRow, EventRow, IndexerStore},
    policy::bleed::{self, BleedState, CircuitBreaker, Observation, TripEvidence},
    writes::ExecutionResult,
};

/// The breaker's answer for a machine at one instant.
#[derive(Debug, Clone)]
pub struct BreakerStatus {
    pub state: BleedState,
    pub trip: Option<BreakerTripRow>,
    /// Escalated trip: automatic reset disabled, owner-page reset required.
    pub owner_reset_required: bool,
    /// Observation rows that could not be read, one reason each.
    ///
    /// Non-empty means `state` was evaluated over an INCOMPLETE set and must
    /// never be presented as a clean bill of health. It also disables the
    /// automatic reset — see [`current_status`].
    pub unreadable_observations: Vec<String>,
}

#[path = "open_losses.rs"]
pub(super) mod open_losses;

impl BreakerStatus {
    /// True when the state below is derived from data we could not fully read.
    pub fn is_degraded(&self) -> bool {
        !self.unreadable_observations.is_empty()
    }
}

/// Read one observation row, or say why it could not be read.
///
/// An unparseable loss is an error, never a zero-loss observation: a window of
/// corrupt rows must not evaluate "clean" and auto-clear a genuine trip (see
/// `current_status`).
fn row_to_obs(r: &BleedObsRow) -> std::result::Result<Observation, String> {
    let realized_loss_raw = r.realized_loss_raw.parse().map_err(|e| {
        format!(
            "observation {} ({}): realized_loss_raw {:?} is unparseable: {e}",
            r.ref_id, r.kind, r.realized_loss_raw
        )
    })?;
    let max_allowed_loss_raw = r.max_allowed_loss_raw.parse().map_err(|e| {
        format!(
            "observation {} ({}): max_allowed_loss_raw {:?} is unparseable: {e}",
            r.ref_id, r.kind, r.max_allowed_loss_raw
        )
    })?;
    Ok(Observation {
        ts_unix: r.ts_unix,
        ref_id: r.ref_id.clone(),
        kind: r.kind.clone(),
        realized_loss_raw,
        max_allowed_loss_raw,
    })
}

/// Reconstruct the state of a recorded trip.
///
/// A trip row that exists means the breaker tripped; the tripped state is
/// preserved unconditionally. Only the evidence can be lost, and a corrupt
/// substitute says what it is rather than posing as a clean `"strikes"` trigger.
fn tripped_from_row(t: &BreakerTripRow) -> BleedState {
    let evidence = match serde_json::from_str::<TripEvidence>(&t.evidence_json) {
        Ok(e) => e,
        Err(e) => TripEvidence {
            reason: format!(
                "{} [trip evidence could not be read: {e} — the trip is real, its detail is not \
                 recoverable]",
                t.reason
            ),
            trigger: "evidence_unreadable".into(),
            window_s: 0,
            actions: vec![],
            total_window_loss_raw: crate::truth::UNVERIFIABLE.into(),
        },
    };
    BleedState::Tripped { evidence }
}

fn breaker_event(
    machine: &str,
    kind: &str,
    dedupe: i64,
    payload: serde_json::Value,
    now: i64,
) -> EventRow {
    EventRow {
        machine: machine.to_string(),
        block: 0,
        tx_hash: format!("breaker:{machine}:{dedupe}"),
        log_index: match kind {
            "BreakerTripped" => 0,
            "BreakerReset" => 1,
            _ => 2,
        },
        kind: kind.to_string(),
        initiator: "system".into(),
        payload_json: payload.to_string(),
        ts_unix: Some(now),
    }
}

/// Evaluate the breaker for a machine RIGHT NOW, applying trip bookkeeping:
/// fresh trips are persisted (with escalation memory), non-escalated trips
/// auto-clear when the window slides clean, escalated trips stay tripped
/// until the owner resets. Every transition is a ledger event.
pub fn current_status(
    store: &Mutex<IndexerStore>,
    machine: &str,
    params: &CircuitBreaker,
    cooldown_s: u64,
    max_window_loss_raw: Option<U256>,
    now: i64,
) -> Result<BreakerStatus> {
    current_status_with(
        store,
        machine,
        params,
        cooldown_s,
        max_window_loss_raw,
        true,
        now,
    )
}

/// [`current_status`]. `nav_known` false: the NAV the
/// cumulative-loss limit is a share of couldn't be read, so a clean-looking
/// window was evaluated without that limit and proves nothing. An open trip
/// is then held, never auto-cleared; it clears on a later evaluation that
/// has the NAV. (A NAV read as zero or less is known: its missing limit is
/// the deliberate no-threshold case, and a clean window clears as before.)
pub fn current_status_with(
    store: &Mutex<IndexerStore>,
    machine: &str,
    params: &CircuitBreaker,
    cooldown_s: u64,
    max_window_loss_raw: Option<U256>,
    nav_known: bool,
    now: i64,
) -> Result<BreakerStatus> {
    let guard = store.lock().unwrap();
    let window_s = params.window_s(cooldown_s);
    let rows = guard.bleed_observations_since(machine, now - window_s as i64 - 1)?;
    let mut observations: Vec<Observation> = Vec::with_capacity(rows.len());
    let mut unreadable: Vec<String> = Vec::new();
    for r in &rows {
        match row_to_obs(r) {
            Ok(o) => observations.push(o),
            Err(why) => {
                tracing::warn!(machine, reason = %why, "breaker observation unreadable");
                unreadable.push(why);
            }
        }
    }
    let evaluated = bleed::evaluate(&observations, now, cooldown_s, params, max_window_loss_raw);

    match guard.latest_breaker_trip(machine)? {
        Some(t) if t.cleared_unix.is_none() && t.escalated => Ok(BreakerStatus {
            state: tripped_from_row(&t),
            trip: Some(t),
            owner_reset_required: true,
            unreadable_observations: unreadable,
        }),
        Some(t) if t.cleared_unix.is_none() => {
            if evaluated.is_tripped() {
                Ok(BreakerStatus {
                    state: evaluated,
                    trip: Some(t),
                    owner_reset_required: false,
                    unreadable_observations: unreadable,
                })
            } else if !unreadable.is_empty() {
                // The window looks clean, but only over the rows we could read.
                // Clearing a real trip on the strength of an incomplete set is
                // the single most dangerous move this function can make, so an
                // unreadable row holds the trip open and hands it to the owner.
                tracing::warn!(
                    machine,
                    unreadable = unreadable.len(),
                    "breaker trip HELD: the window evaluated clean but {} observation(s) could \
                     not be read; automatic reset requires a fully readable window",
                    unreadable.len()
                );
                Ok(BreakerStatus {
                    state: tripped_from_row(&t),
                    trip: Some(t),
                    owner_reset_required: true,
                    unreadable_observations: unreadable,
                })
            } else if !nav_known {
                // Clean only without the cumulative limit.
                tracing::debug!(
                    machine,
                    "breaker trip held: the NAV couldn't be read, so the window can't be judged clean"
                );
                Ok(BreakerStatus {
                    state: tripped_from_row(&t),
                    trip: Some(t),
                    owner_reset_required: false,
                    unreadable_observations: unreadable,
                })
            } else {
                // Window slid clean → automatic reset, evented.
                guard.clear_breaker_trip(t.id, now, "auto")?;
                let _ = guard.insert_event(&breaker_event(
                    machine,
                    "BreakerReset",
                    now,
                    serde_json::json!({ "by": "auto", "trip_id": t.id, "tripped_unix": t.tripped_unix }),
                    now,
                ));
                Ok(BreakerStatus {
                    state: evaluated,
                    trip: None,
                    owner_reset_required: false,
                    unreadable_observations: unreadable,
                })
            }
        }
        _ => {
            if let BleedState::Tripped { evidence } = &evaluated {
                // Re-trip escalation: a previous trip (cleared or not) within
                // the escalation window disables automatic reset.
                let escalated =
                    guard.breaker_trip_within(machine, now, params.retrip_escalation_window_s)?;
                let id = guard.insert_breaker_trip(
                    machine,
                    now,
                    &evidence.reason,
                    &serde_json::to_string(evidence).unwrap_or_default(),
                    escalated,
                )?;
                let _ = guard.insert_event(&breaker_event(
                    machine,
                    "BreakerTripped",
                    now,
                    serde_json::json!({
                        "trip_id": id,
                        "escalated": escalated,
                        "reason": evidence.reason,
                        "trigger": evidence.trigger,
                        "actions": evidence.actions,
                    }),
                    now,
                ));
                tracing::warn!(machine, escalated, reason = %evidence.reason, "circuit breaker TRIPPED");
                return Ok(BreakerStatus {
                    state: evaluated,
                    trip: guard.latest_breaker_trip(machine)?,
                    owner_reset_required: escalated,
                    unreadable_observations: unreadable,
                });
            }
            Ok(BreakerStatus {
                state: evaluated,
                trip: None,
                owner_reset_required: false,
                unreadable_observations: unreadable,
            })
        }
    }
}

/// Owner-page reset: clears the latest uncleared trip (escalated or not) and
/// lifts every unmeasured-loss hold. Returns false when there was nothing to
/// reset.
pub fn owner_reset(store: &Mutex<IndexerStore>, machine: &str, now: i64) -> Result<bool> {
    let guard = store.lock().unwrap();
    // The owner's reset also lifts every position held because an
    // action on it could not be checked for loss — with or without a trip.
    let holds_cleared = guard.delete_bleed_observations_of_kind(machine, UNMEASURED)?;
    if holds_cleared > 0 {
        let _ = guard.insert_event(&breaker_event(
            machine,
            "LossHoldsReset",
            now,
            serde_json::json!({ "by": "owner", "holds_cleared": holds_cleared }),
            now,
        ));
    }
    match guard.latest_breaker_trip(machine)? {
        Some(t) if t.cleared_unix.is_none() => {
            guard.clear_breaker_trip(t.id, now, "owner")?;
            // The owner reviewed these losses: forgive the current window so
            // the SAME observations cannot immediately re-trip (escalated).
            guard.delete_bleed_observations_before(machine, now)?;
            let _ = guard.insert_event(&breaker_event(
                machine,
                "BreakerReset",
                now,
                serde_json::json!({ "by": "owner", "trip_id": t.id, "tripped_unix": t.tripped_unix, "escalated": t.escalated }),
                now,
            ));
            Ok(true)
        }
        _ => Ok(holds_cleared > 0),
    }
}

/// What an owner's reset would clear right now, exactly: the open
/// trip and every unmeasured-loss observation (the holds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetFacts {
    pub trip: Option<i64>,
    /// `(ref_id, detail_json)`, sorted.
    pub holds: Vec<(String, String)>,
}

impl ResetFacts {
    pub fn is_empty(&self) -> bool {
        self.trip.is_none() && self.holds.is_empty()
    }

    /// The identity of the trip and of every hold, as the owner signs it.
    pub fn signed(&self) -> serde_json::Value {
        let holds: Vec<serde_json::Value> = self
            .holds
            .iter()
            .map(|(ref_id, detail)| {
                let d: serde_json::Value = serde_json::from_str(detail).unwrap_or_default();
                serde_json::json!({
                    "ref_id": ref_id,
                    "kind": UNMEASURED,
                    "position_id": d["position_id"],
                    "tx_block": d["tx_block"],
                    "detail_digest": format!("{:x}", alloy::primitives::keccak256(detail.as_bytes())),
                })
            })
            .collect();
        serde_json::json!({"trip": self.trip, "holds": holds})
    }
}

/// Read [`ResetFacts`] for `machine`.
pub fn reset_facts(store: &Mutex<IndexerStore>, machine: &str) -> Result<ResetFacts> {
    let guard = store.lock().unwrap();
    let trip = guard
        .latest_breaker_trip(machine)?
        .filter(|t| t.cleared_unix.is_none())
        .map(|t| t.id);
    let mut holds: Vec<(String, String)> = guard
        .bleed_observations_since(machine, i64::MIN)?
        .into_iter()
        .filter(|r| r.kind == UNMEASURED)
        .map(|r| (r.ref_id, r.detail_json))
        .collect();
    holds.sort();
    Ok(ResetFacts { trip, holds })
}

/// The owner's reset of exactly `facts`, compare-and-clear in one
/// store transaction. `false`: the live trip or holds differ, nothing was
/// cleared. Ledger events as [`owner_reset`] writes them.
pub fn owner_reset_exact(
    store: &Mutex<IndexerStore>,
    machine: &str,
    facts: &ResetFacts,
    now: i64,
) -> Result<bool> {
    let guard = store.lock().unwrap();
    if !guard.owner_reset_exact(machine, facts.trip, &facts.holds, now, "owner")? {
        return Ok(false);
    }
    if !facts.holds.is_empty() {
        let _ = guard.insert_event(&breaker_event(
            machine,
            "LossHoldsReset",
            now,
            serde_json::json!({ "by": "owner", "holds_cleared": facts.holds.len() }),
            now,
        ));
    }
    if let Some(id) = facts.trip {
        let _ = guard.insert_event(&breaker_event(
            machine,
            "BreakerReset",
            now,
            serde_json::json!({ "by": "owner", "trip_id": id }),
            now,
        ));
    }
    Ok(true)
}

/// The page's reset: clears exactly the trip and holds the owner was shown and signed (`signed` is
/// [`ResetFacts::signed`] as the signed question carried it), compared again inside the clear's one
/// transaction. `Some(false)`: nothing is open, nothing to clear. `None`: something changed since,
/// nothing was cleared, a later hold stays.
pub fn owner_reset_as_signed(
    store: &Mutex<IndexerStore>,
    machine: &str,
    signed: &serde_json::Value,
    now: i64,
) -> Result<Option<bool>> {
    let live = reset_facts(store, machine)?;
    if live.is_empty() {
        return Ok(Some(false));
    }
    // The page adds its own `request` to the facts; the trip and the holds are what was shown.
    let shown = live.signed();
    let same = ["trip", "holds"]
        .iter()
        .all(|k| signed.get(*k) == shown.get(*k));
    if !same || !owner_reset_exact(store, machine, &live, now)? {
        return Ok(None);
    }
    Ok(Some(true))
}

/// Record one executed action's realized-loss observation (oracle-priced —
/// the SAME estimation posture as the watchdog, so the two consumers agree
/// on what "bleeding" means). Best-effort by design: an estimation that
/// cannot be completed (unpriceable token, no position baseline) records
/// nothing and says so at debug level — it must never fail an execution.
pub async fn record_observation(
    ctx: &super::PipelineCtx,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    result: &ExecutionResult,
    sim: &crate::writes::SimulationResult,
) {
    if result.status != "success" {
        return;
    }
    if let Err(e) = record_observation_inner(ctx, machine, cfg, result, sim).await {
        // WARN: a skipped observation is an action the breaker did not see,
        // a hole in the rail's coverage.
        tracing::warn!(
            machine,
            error = %e,
            "bleed observation NOT recorded — this execution is absent from the circuit \
             breaker's window and cannot contribute to a trip"
        );
    }
}

/// Read a decoded event's amount field, or refuse.
///
/// A missing or corrupt field is refused, never read as zero: a zero amount
/// prices to a zero loss, which the breaker cannot trip on.
fn parse_event_amount(event: &serde_json::Value, field: &str) -> Result<U256> {
    let raw = event[field].as_str().ok_or_else(|| {
        Error::InvalidParams(format!(
            "decoded event is missing `{field}`, so the loss it represents cannot be measured"
        ))
    })?;
    raw.parse().map_err(|e| {
        Error::InvalidParams(format!(
            "decoded event `{field}` = {raw:?} is unparseable: {e}"
        ))
    })
}

/// The token's scale, or an error naming the token.
///
/// There is no default scale: pricing divides by it, so a wrong one misstates
/// the loss. An unknown scale is an error (see the `unpriceable` arms) and the
/// unrecorded observation is warned.
async fn token_decimals(
    provider: &crate::chain::RootProvider,
    token: alloy::primitives::Address,
) -> Result<u8> {
    IERC20::new(token, provider)
        .decimals()
        .call()
        .await
        .map_err(|e| Error::Rpc(format!("decimals() for token {token}: {e}")))
}

async fn record_observation_inner(
    ctx: &super::PipelineCtx,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    result: &ExecutionResult,
    sim: &crate::writes::SimulationResult,
) -> Result<()> {
    // Only a Swap or a valued PositionManaged event records anything below, so
    // the decoded events are checked before any chain read; a call with no
    // priced events costs no RPC round-trips.
    let has_swap = result.decoded_events.iter().any(|e| e["event"] == "Swap");
    let pm = result
        .decoded_events
        .iter()
        .find(|e| e["event"] == "PositionManaged");
    if !has_swap {
        return match pm {
            Some(pm) => record_manage(ctx, machine, cfg, result, sim, pm).await,
            None => Ok(()),
        };
    }

    let provider = ctx.providers.get(&cfg.chain)?;
    let module = IMakinaXModule::new(cfg.module, provider);
    let (acct_ccy, _dec) = super::ccy_context(provider, cfg.module).await?;
    let now = chrono::Utc::now().timestamp();
    let ref_id = result
        .tx_hash
        .clone()
        .unwrap_or_else(|| result.idempotency_key.clone());

    // Swap: loss = ref(input) − ref(output); allowed = maxSwapLossBps × ref(input).
    if let Some(swap) = result.decoded_events.iter().find(|e| e["event"] == "Swap") {
        let in_token: alloy::primitives::Address = swap["input_token"]
            .as_str()
            .unwrap_or_default()
            .parse()
            .map_err(|e| Error::InvalidParams(format!("swap input_token: {e}")))?;
        let out_token: alloy::primitives::Address = swap["output_token"]
            .as_str()
            .unwrap_or_default()
            .parse()
            .map_err(|e| Error::InvalidParams(format!("swap output_token: {e}")))?;
        // An unparseable amount is refused, not zeroed.
        let in_amt: U256 = parse_event_amount(swap, "input_amount")?;
        let out_amt: U256 = parse_event_amount(swap, "output_amount")?;
        let in_priced = super::price_token(
            provider,
            cfg.module,
            acct_ccy,
            in_token,
            in_amt,
            token_decimals(provider, in_token).await?,
        )
        .await
        .ok_or_else(|| Error::InvalidParams("swap input unpriceable".into()))?;
        let out_priced = super::price_token(
            provider,
            cfg.module,
            acct_ccy,
            out_token,
            out_amt,
            token_decimals(provider, out_token).await?,
        )
        .await
        .ok_or_else(|| Error::InvalidParams("swap output unpriceable".into()))?;
        let bps: U256 = module
            .maxSwapLossBps()
            .call()
            .await
            .map_err(|e| Error::Rpc(format!("maxSwapLossBps: {e}")))?;
        let loss = in_priced.saturating_sub(out_priced);
        let allowed = in_priced * bps / U256::from(10_000u64);
        insert_obs(
            ctx,
            machine,
            now,
            &ref_id,
            "swap",
            loss,
            allowed,
            serde_json::json!({
                "input_priced": in_priced.to_string(), "output_priced": out_priced.to_string(),
            }),
        )?;
        return Ok(());
    }

    Ok(())
}

/// Everything needed to measure — or later RE-measure — one deposit or
/// withdrawal. Stored with an unmeasured observation so the check can be
/// retried after a transient failure.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ManageInputs {
    position_id: String,
    /// The module's value after the transaction (from its event).
    value_new: String,
    tx_hash: Option<String>,
    tx_block: Option<u64>,
    /// The executed call's own calldata (0x-hex).
    calldata: String,
    /// The operator that sent it.
    operator: String,
}

/// Why an action could not be measured, and whether only an owner reset may
/// lift the resulting hold (the call did not value the managed position
/// itself — an integrity problem, not a transient one).
#[derive(Debug)]
struct Unmeasurable {
    reason: String,
    owner_reset_only: bool,
    /// The Safe's balances fell beyond every transfer and the drop could not
    /// be counted: retried, but only a successful re-measurement or
    /// an owner reset lifts it — never a later action, which would let the
    /// drop go uncounted.
    remeasure_only: bool,
    /// No connection could show the state before it, or finish measuring it, and that can change.
    open: bool,
}

impl Unmeasurable {
    /// Waits to be measured; after a while the module's own check stands in ([`open_losses`]).
    fn open(reason: impl std::fmt::Display) -> Self {
        Self {
            open: true,
            ..Self::retryable(reason)
        }
    }
    fn retryable(reason: impl std::fmt::Display) -> Self {
        Self {
            reason: reason.to_string(),
            owner_reset_only: false,
            remeasure_only: false,
            open: false,
        }
    }
    fn integrity(reason: impl std::fmt::Display) -> Self {
        Self {
            reason: reason.to_string(),
            owner_reset_only: true,
            remeasure_only: false,
            open: false,
        }
    }
    fn uncounted_drop(reason: impl std::fmt::Display) -> Self {
        Self {
            reason: reason.to_string(),
            owner_reset_only: false,
            remeasure_only: true,
            open: false,
        }
    }
}

/// Record one deposit or withdrawal: measured against the position's
/// value just before the transaction and the Safe's token flows read from the
/// executed transaction's receipt; otherwise recorded UNMEASURED — never
/// skipped silently, never computed from missing flow data. See
/// [`unmeasured_holds`] for what an unmeasured action holds and what lifts it.
async fn record_manage(
    ctx: &super::PipelineCtx,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    result: &ExecutionResult,
    sim: &crate::writes::SimulationResult,
    pm: &serde_json::Value,
) -> Result<()> {
    let now = chrono::Utc::now().timestamp();
    let ref_id = result
        .tx_hash
        .clone()
        .unwrap_or_else(|| result.idempotency_key.clone());
    let inputs = ManageInputs {
        position_id: pm["position_id"].as_str().unwrap_or_default().to_string(),
        value_new: pm["value"].as_str().unwrap_or_default().to_string(),
        tx_hash: result.tx_hash.clone(),
        tx_block: result.block,
        calldata: sim.call.data.clone(),
        operator: sim.call.from.clone(),
    };
    if pm["with_valuation"] != true {
        // Orbit always pairs the library's accounting instruction with a
        // managed position, so an unvalued manage on a position the library
        // CAN value came from a call built some other way. A position the
        // package gives no valuation for has nothing to measure.
        let valuable = ctx
            .lib(machine)
            .is_ok_and(|l| l.paired_accounting(&inputs.position_id).is_ok());
        if !valuable {
            return Ok(());
        }
        let why =
            Unmeasurable::integrity("the transaction did not value a position that can be valued");
        return insert_unmeasured(ctx, machine, now, &ref_id, &inputs, &why);
    }
    let sim_before = result.block.and_then(|b| sim_value_before(sim, b));
    match measure_manage(ctx, cfg, &inputs, sim_before, None).await {
        Ok((loss, allowed, kind, detail)) => {
            insert_obs(ctx, machine, now, &ref_id, kind, loss, allowed, detail)
        }
        Err(why) => insert_unmeasured(ctx, machine, now, &ref_id, &inputs, &why),
    }
}

/// Orbit's own deposit or withdrawal on an RPC whose past-block reads the
/// loss check cannot trust. The module itself compares the
/// position's value change with the Safe's flows inside the transaction and
/// reverts beyond its loss caps (`max_value_loss_exceeded`,
/// WeirollComponent._managePosition; `policy::matrix` mirrors it). So the
/// action is recorded as checked on chain (no loss, no strike) only when:
/// the receipt succeeded; the transaction is exactly the direct
/// `managePosition` call to the module that was checked; its
/// `PositionManaged` event for this position says `withValuation` and
/// `withAccountingChecks`; and both of the module's position loss caps can
/// be read (any value enforces, 0 included). Otherwise it is the hold.
async fn checked_on_chain<P: alloy::providers::Provider<alloy::network::Ethereum>>(
    provider: &P,
    cfg: &crate::settings::MachineConfig,
    calldata: &[u8],
    tx_hash: alloy::primitives::B256,
    position: U256,
    tx_block: u64,
) -> std::result::Result<(U256, U256, &'static str, serde_json::Value), Unmeasurable> {
    use crate::chain::block_tags::NO_HISTORY;
    let hold = |why: &str| Unmeasurable::retryable(format!("{NO_HISTORY} {why}"));
    let tx = provider
        .get_transaction_by_hash(tx_hash)
        .await
        .map_err(|_| hold("The transaction could not be read."))?
        .ok_or_else(|| hold("The transaction is not available yet."))?;
    {
        use alloy::consensus::Transaction as _;
        executed_call_matches(tx.inner.to(), tx.inner.input(), cfg.module, calldata)?;
    }
    let receipt = provider
        .get_transaction_receipt(tx_hash)
        .await
        .map_err(|_| hold("The transaction receipt could not be read."))?
        .ok_or_else(|| hold("The transaction receipt is not available yet."))?;
    if !receipt.status() {
        return Err(hold("The transaction receipt says it reverted."));
    }
    let event = receipt
        .inner
        .logs()
        .iter()
        .filter(|l| l.address() == cfg.module)
        .filter_map(|l| l.log_decode::<IMakinaXModule::PositionManaged>().ok())
        .map(|l| l.inner.data)
        .find(|e| e.positionId == position)
        .ok_or_else(|| hold("The module did not report this position change."))?;
    if !(event.withValuation && event.withAccountingChecks) {
        return Err(hold("The module did not check this change on chain."));
    }
    // The receipt-only part still runs: the module checked only the declared
    // affected tokens. Shared with the watchdog.
    let acct_ccy = IMakinaXModule::new(cfg.module, provider)
        .accountingCurrency()
        .call()
        .await
        .map_err(|_| hold("The module's accounting currency could not be read."))?;
    let affected =
        crate::chain::position_value::manage_affected_tokens(calldata).unwrap_or_default();
    let exempt = executed_exempt(calldata);
    let checked = crate::chain::position_value::check_receipt_on_chain(
        provider,
        cfg.module,
        cfg.safe,
        acct_ccy,
        acct_ccy,
        receipt.inner.logs(),
        &affected,
        &exempt,
        &executed_issuers(calldata),
    )
    .await
    .map_err(|why| {
        use crate::chain::position_value::NotCheckedOnChain as N;
        match why {
            N::Unanswered(why) => hold(&format!("{why}.")),
            N::Unbounded {
                increase_bps,
                decrease_bps,
            } => hold(
                &crate::chain::position_value::unbounded_cap_note(increase_bps, decrease_bps)
                    .unwrap_or_default(),
            ),
            N::Cannot(why) => Unmeasurable::uncounted_drop(format!("{NO_HISTORY} {why}.")),
        }
    })?;
    let limit =
        crate::chain::position_value::cap_percent(checked.increase_bps, checked.decrease_bps);
    // What the module did not see counts in full toward a pause (allowed =
    // the loss); what it did see is bounded by its limit, never a measured 0.
    let loss = checked.outside_loss;
    Ok((
        loss,
        loss,
        CHECKED_ON_CHAIN,
        serde_json::json!({
            "position_id": position.to_string(),
            "tx_block": tx_block,
            "value_new": event.value.to_string(),
            "note": CHECKED_ON_CHAIN_NOTE,
            "loss": format!("bounded by your module's limit of {limit}"),
            "counted_outside_the_module": loss.to_string(),
            "outside_priced_at": "latest",
            "native": "not seen on this network connection",
            "max_increase_loss_bps": checked.increase_bps.to_string(),
            "max_decrease_loss_bps": checked.decrease_bps.to_string(),
        }),
    ))
}

/// The position's value after an earlier action of the same sender in the same block, if there is
/// one: the action starts from there, not from the block before.
async fn earlier_in_block<P: alloy::providers::Provider<alloy::network::Ethereum>>(
    provider: &P,
    module: alloy::primitives::Address,
    position: U256,
    tx: &alloy::rpc::types::Transaction,
    tx_block: u64,
) -> std::result::Result<Option<U256>, Unmeasurable> {
    use alloy::consensus::Transaction as _;
    use alloy::sol_types::SolEvent as _;
    let unread = |e: &dyn std::fmt::Display| {
        Unmeasurable::open(format!(
            "the block's earlier actions could not be read: {e}"
        ))
    };
    let before = alloy::eips::BlockId::number(tx_block.saturating_sub(1));
    let count = provider
        .get_transaction_count(tx.inner.signer())
        .block_id(before);
    if count.await.map_err(|e| unread(&e))? >= tx.inner.nonce() {
        return Ok(None);
    }
    let own = tx
        .transaction_index
        .ok_or_else(|| unread(&"no place in the block"))?;
    let filter = alloy::rpc::types::Filter::new()
        .address(module)
        .event_signature(IMakinaXModule::PositionManaged::SIGNATURE_HASH)
        .topic3(alloy::primitives::B256::from(position))
        .select(tx_block..=tx_block);
    let logs = provider.get_logs(&filter).await.map_err(|e| unread(&e))?;
    let earlier = logs
        .iter()
        .filter(|l| l.transaction_index.is_some_and(|i| i < own))
        .filter_map(|l| {
            Some((
                l.log_index?,
                l.log_decode::<IMakinaXModule::PositionManaged>().ok()?,
            ))
        })
        .filter(|(_, event)| event.inner.data.withValuation)
        .max_by_key(|(index, _)| *index);
    Ok(earlier.map(|(_, event)| event.inner.data.value))
}

/// Where one action is measured.
#[derive(Clone, Copy)]
enum On<'a> {
    /// Every connection of the list serves the state before it.
    Listed,
    /// This connection alone does. No number comes from another one.
    Alone(&'a crate::chain::RootProvider),
    /// None does: the module's own check, which ran inside the transaction, stands in.
    Nowhere,
}

type Loss = std::result::Result<(U256, U256, &'static str, serde_json::Value), Unmeasurable>;

/// Measures an action where it can be measured. What one connection doesn't answer says nothing
/// about the others.
///
/// `turn`: a repeated look. Each one starts with another connection, so that one that takes all the
/// time isn't always in front of the others.
async fn measure_manage(
    ctx: &super::PipelineCtx,
    cfg: &crate::settings::MachineConfig,
    inputs: &ManageInputs,
    sim_before: Option<U256>,
    turn: Option<u32>,
) -> Loss {
    use crate::chain::block_tags::Past;
    own_call(inputs)?;
    let mut fit = match past_of(ctx, cfg, inputs).await {
        Past::All if turn.is_some() => {
            let all = ctx.settings.rpc_urls.get(&cfg.chain);
            all.map(|e| e.list()).unwrap_or_default()
        }
        Past::All => {
            return measure_manage_on(ctx, cfg, inputs, sim_before, On::Listed).await;
        }
        Past::None => {
            return measure_manage_on(ctx, cfg, inputs, None, On::Nowhere).await;
        }
        Past::Open => {
            return Err(Unmeasurable::open(
                "no network connection could show the state before the transaction yet",
            ));
        }
        Past::Some(fit) => fit,
    };
    let first = turn.map_or(0, |t| t as usize) % fit.len().max(1);
    fit.rotate_left(first);
    // One after the other, each for the whole measurement.
    for endpoint in &fit {
        let Ok(one) = crate::chain::block_tags::alone(endpoint) else {
            continue;
        };
        let measuring = measure_manage_on(ctx, cfg, inputs, None, On::Alone(&one));
        let time = crate::chain::block_tags::MEASURING;
        let Ok(measured) = tokio::time::timeout(time, measuring).await else {
            continue;
        };
        match measured {
            Err(why) if !why.owner_reset_only && !why.remeasure_only => {
                tracing::debug!(
                    reason = why.reason,
                    "one connection didn't finish the measurement"
                );
            }
            done => return done,
        }
    }
    Err(Unmeasurable::open(
        "no network connection finished measuring it yet",
    ))
}

/// What the wallet's connections say about the state before an action. Whatever is wrong with the
/// inputs themselves is told by the measurement.
async fn past_of(
    ctx: &super::PipelineCtx,
    cfg: &crate::settings::MachineConfig,
    inputs: &ManageInputs,
) -> crate::chain::block_tags::Past {
    use crate::chain::block_tags::{Past, past_in, transaction_in};
    use alloy::consensus::Transaction as _;
    let hash = inputs.tx_hash.as_deref().and_then(|h| h.parse().ok());
    let (Some(hash), Some(block)) = (hash, inputs.tx_block) else {
        return Past::All;
    };
    let Some(before) = block.checked_sub(1) else {
        return Past::None;
    };
    let endpoints = ctx.settings.rpc_urls.get(&cfg.chain);
    let endpoints = endpoints.map(|e| e.list()).unwrap_or_default();
    if endpoints.is_empty() {
        return Past::None;
    }
    let Ok(Some(tx)) = transaction_in(&endpoints, hash).await else {
        return Past::Open;
    };
    let (sender, nonce) = (tx.inner.signer(), tx.inner.nonce());
    past_in(&cfg.chain, &endpoints, sender, nonce, before).await
}

type OwnCall = (Vec<u8>, crate::chain::module::IMakinaXModule::Instruction);

/// The action's own call and what it is valued with. Nothing here asks the network, so a call that
/// can't be measured anywhere is known as one before any connection is asked.
///
/// Exact form first, then identity: a value read with an accounting instruction for some other
/// position says nothing about this one, and neither does the simulation of that same call, so there
/// is no fallback here.
fn own_call(inputs: &ManageInputs) -> std::result::Result<OwnCall, Unmeasurable> {
    use crate::chain::position_value::{ManageAccounting, manage_accounting};
    let position_id = inputs.position_id.as_str();
    let calldata = alloy::primitives::hex::decode(&inputs.calldata).map_err(|e| {
        Unmeasurable::retryable(format!("the call's own data could not be read: {e}"))
    })?;
    strictly_encoded(&calldata)?;
    match manage_accounting(&calldata) {
        Some(ManageAccounting::Matched(acct)) if acct.positionId.to_string() == position_id => {
            Ok((calldata, acct))
        }
        Some(ManageAccounting::Matched(acct)) => Err(Unmeasurable::integrity(format!(
            "the call values position {}, not the managed position {position_id}",
            acct.positionId
        ))),
        Some(ManageAccounting::Mismatched { managed, accounted }) => Err(Unmeasurable::integrity(
            format!("the call values position {accounted}, not the managed position {managed}"),
        )),
        Some(ManageAccounting::Empty) => Err(Unmeasurable::integrity(
            "the call carries no valuation for the managed position",
        )),
        None => Err(Unmeasurable::retryable(
            "the call's own data is not a position change",
        )),
    }
}

async fn measure_manage_on(
    ctx: &super::PipelineCtx,
    cfg: &crate::settings::MachineConfig,
    inputs: &ManageInputs,
    sim_before: Option<U256>,
    on: On<'_>,
) -> Loss {
    use crate::chain::position_value::{
        balances_around, block_safe_transfers, manage_affected_tokens, other_tx_flows,
        position_value_before, price_at,
    };
    use alloy::providers::Provider as _;
    let position_id = inputs.position_id.as_str();
    let (calldata, acct) = own_call(inputs)?;
    let value_new: U256 = inputs
        .value_new
        .parse()
        .map_err(|e| Unmeasurable::retryable(format!("the value after is unreadable: {e}")))?;
    let tx_block = inputs
        .tx_block
        .ok_or_else(|| Unmeasurable::retryable("the transaction's block is unknown"))?;
    let tx_hash: alloy::primitives::B256 = inputs
        .tx_hash
        .as_deref()
        .unwrap_or_default()
        .parse()
        .map_err(|e| Unmeasurable::retryable(format!("the transaction hash is unknown: {e}")))?;
    let operator: alloy::primitives::Address = inputs
        .operator
        .parse()
        .map_err(|e| Unmeasurable::retryable(format!("the sending operator is unreadable: {e}")))?;
    let provider = match on {
        On::Alone(provider) => provider,
        On::Listed | On::Nowhere => ctx
            .providers
            .get(&cfg.chain)
            .map_err(Unmeasurable::retryable)?,
    };
    // Without a connection that serves the state before it, Orbit relies on the module's own
    // check, which runs inside the transaction (`checked_on_chain`); without it, the hold.
    if matches!(on, On::Nowhere) {
        return checked_on_chain(provider, cfg, &calldata, tx_hash, acct.positionId, tx_block)
            .await;
    }
    let module = IMakinaXModule::new(cfg.module, provider);
    let at = alloy::eips::BlockId::number(tx_block);

    // The transaction that ran must be exactly the call whose data we read.
    let tx = provider
        .get_transaction_by_hash(tx_hash)
        .await
        .map_err(|e| Unmeasurable::retryable(format!("the transaction could not be read: {e}")))?
        .ok_or_else(|| Unmeasurable::retryable("the transaction is not available"))?;
    {
        use alloy::consensus::Transaction as _;
        executed_call_matches(tx.inner.to(), tx.inner.input(), cfg.module, &calldata)?;
    }

    // Everything below is read AS OF the transaction (values before it at
    // tx_block − 1; prices, decimals, limits and the currency at tx_block), so
    // a measurement taken later — a retry — reads what the transaction met,
    // never today's prices.
    let acct_ccy = module
        .accountingCurrency()
        .block(at)
        .call()
        .await
        .map_err(|e| {
            Unmeasurable::retryable(format!("accountingCurrency at block {tx_block}: {e}"))
        })?;

    // The position's value immediately before THIS transaction — never the
    // last recorded event value, which carries every price move since and
    // would read as loss (or hide one).
    let earlier = earlier_in_block(provider, cfg.module, acct.positionId, &tx, tx_block).await?;
    let chain = match earlier {
        Some(value) => Ok(value),
        None => position_value_before(provider, cfg.module, operator, &acct, tx_block).await,
    };
    if let Err(e) = &chain {
        tracing::warn!(position_id, error = %e, "pre-transaction position value unavailable from chain");
    }
    let chain_reason = chain.as_ref().err().map(|e| e.to_string());
    let (value_prev, baseline_source) = choose_baseline(chain, sim_before).ok_or_else(|| {
        Unmeasurable::retryable(format!(
            "the value before the transaction could not be read ({}) and the simulation no \
             longer covers its block",
            chain_reason.unwrap_or_default()
        ))
    })?;

    // The Safe's token flows as they actually happened: the executed
    // receipt's Transfer logs. A simulation
    // can lack flow evidence entirely (an eth_call fallback has none), and a
    // loss computed from missing flows is fiction — so no receipt, no number.
    let receipt = provider
        .get_transaction_receipt(tx_hash)
        .await
        .map_err(|e| {
            Unmeasurable::retryable(format!("the transaction receipt could not be read: {e}"))
        })?
        .ok_or_else(|| Unmeasurable::retryable("the transaction receipt is not available"))?;
    if !receipt.status() {
        return Err(Unmeasurable::retryable(
            "the transaction receipt says it reverted",
        ));
    }
    // Every ERC-20 flow of the Safe in the receipt, of any token, netted per
    // token and priced at the transaction's block. The watchdog counts the same way (shared code).
    let tokens = manage_affected_tokens(&calldata).unwrap_or_default();
    let exempt = executed_exempt(&calldata);
    let (flows, counted) = count_safe_flows(
        receipt.inner.logs(),
        cfg.safe,
        &tokens,
        &exempt,
        &executed_issuers(&calldata),
        |token, amount| {
            crate::chain::position_value::price_flow(
                provider,
                cfg.module,
                acct_ccy,
                acct_ccy,
                token,
                amount,
                Some(tx_block),
            )
        },
        // Only a reduction sets what came in against it; a deposit never
        // credits inflows, so they are not priced (an unpriceable one cannot
        // block a deposit). For a debt, a borrow is the one.
        crate::chain::position_value::manage_uses_inflow(value_prev, value_new, acct.isDebt),
    )
    .await?;
    for token in &counted.left_out {
        tracing::info!(
            position_id,
            ?token,
            "a position token the call declares is left out of the flows: it is part of the position's value"
        );
    }

    // Cross-check the logs against what the Safe's balances did over the
    // block, for every token with a counted flow and every affected
    // token. A block-level balance also sees the block's other transactions
    // touching the Safe (the owner sending in the same block, another
    // module), so their own Transfer logs explain their part. A drop still
    // unexplained (a native outflow, a false Transfer log, a rebasing
    // token's rounding) is priced at the transaction's block and added to
    // the loss in full below; a native or unpriceable one is a hold that only
    // its own successful re-measurement or an owner reset lifts.
    let mut checked: Vec<_> = tokens.clone();
    for (token, ..) in &flows {
        if !checked.contains(token) && !counted.left_out.contains(token) {
            checked.push(*token);
        }
    }
    checked.sort();
    let block_hash = match (receipt.block_hash, receipt.block_number) {
        (Some(hash), Some(n)) if n == tx_block => hash,
        _ => {
            return Err(Unmeasurable::retryable(
                "the transaction receipt does not place it in its recorded block",
            ));
        }
    };
    let block_logs = block_safe_transfers(provider, block_hash, cfg.safe, &checked)
        .await
        .map_err(Unmeasurable::retryable)?;
    let others = other_tx_flows(&block_logs, tx_hash, cfg.safe, &checked).ok_or_else(|| {
        Unmeasurable::retryable("a transfer in the transaction's block names no transaction")
    })?;
    let balances = balances_around(provider, cfg.safe, &checked, tx_block)
        .await
        .map_err(Unmeasurable::retryable)?;
    let (unexplained, unexplained_detail) = account_unexplained(
        &flows,
        &others,
        &balances,
        &counted.left_out,
        |token, amount| price_at(provider, cfg.module, acct_ccy, token, amount, tx_block),
    )
    .await?;
    let CountedFlows {
        outflow, inflow, ..
    } = counted;

    let inc_bps: U256 = module
        .maxPositionIncreaseLossBps()
        .block(at)
        .call()
        .await
        .map_err(|e| Unmeasurable::retryable(format!("maxPositionIncreaseLossBps: {e}")))?;
    let dec_bps: U256 = module
        .maxPositionDecreaseLossBps()
        .block(at)
        .call()
        .await
        .map_err(|e| Unmeasurable::retryable(format!("maxPositionDecreaseLossBps: {e}")))?;
    let (loss, allowed, kind) = manage_loss_counting(
        value_prev,
        value_new,
        outflow,
        inflow,
        unexplained,
        inc_bps,
        dec_bps,
        // The executed call's own debt flag (matched above, bound by
        // its signed leaf, checked by the module that ran it).
        acct.isDebt,
    );
    Ok((
        loss,
        allowed,
        kind,
        serde_json::json!({
            "position_id": position_id,
            "tx_block": tx_block,
            "value_prev": value_prev.to_string(),
            "baseline_source": baseline_source,
            "value_new": value_new.to_string(),
            "outflow_priced": outflow.to_string(),
            "inflow_priced": inflow.to_string(),
            "flows_source": "receipt",
            "priced_at_block": tx_block,
            "unexplained_priced": unexplained.to_string(),
            "unexplained_drop": unexplained_detail,
            "is_debt": acct.isDebt,
        }),
    ))
}

/// A `managePosition` call is read only in its one exact encoding
/// ([`manage_call_is_exact`](crate::chain::position_value::manage_call_is_exact)).
/// Otherwise what it values cannot be trusted: an integrity hold, like a
/// call that values another position. Data that is not a `managePosition`
/// call at all is left to the identity check.
fn strictly_encoded(calldata: &[u8]) -> std::result::Result<(), Unmeasurable> {
    match crate::chain::position_value::manage_call_is_exact(calldata) {
        Some(false) => Err(Unmeasurable::integrity(
            "the call's data is not in its one exact form, so what it values cannot be trusted",
        )),
        Some(true) | None => Ok(()),
    }
}

/// The executed transaction must be exactly the checked call: sent to the
/// module with byte-identical input. Anything else is an integrity hold.
fn executed_call_matches(
    to: Option<alloy::primitives::Address>,
    input: &[u8],
    module: alloy::primitives::Address,
    calldata: &[u8],
) -> std::result::Result<(), Unmeasurable> {
    if to != Some(module) || input != calldata {
        return Err(Unmeasurable::integrity(
            "the transaction that ran is not the call that was checked",
        ));
    }
    Ok(())
}

/// The Safe's `(token, received, sent)` flows, or its `(token, before,
/// after)` balances over a block.
type TokenTriples = [(alloy::primitives::Address, U256, U256)];

/// Account for what the Safe's balances did over the transaction's block
/// This transaction's flows (`this`) and the block's other
/// transactions' flows (`others`, e.g. the owner sending from the Safe in the
/// same block) explain the balances first. Whatever drop is left is priced
/// with `price` (at the transaction's block) and returned as extra loss: a
/// real hidden drain counts as loss, a rounding residue (a rebasing token's
/// wei) prices to about nothing. A native drop (no transfer logs to explain
/// it) or a drop that cannot be priced is a retried hold that only its own
/// successful re-measurement or an owner reset lifts — never an
/// owner-reset-only one, never dropped. Returns the priced total and one
/// detail entry per drop.
async fn account_unexplained<F, Fut>(
    this: &TokenTriples,
    others: &TokenTriples,
    balances: &TokenTriples,
    position_tokens: &[alloy::primitives::Address],
    mut price: F,
) -> std::result::Result<(U256, Vec<serde_json::Value>), Unmeasurable>
where
    F: FnMut(alloy::primitives::Address, U256) -> Fut,
    Fut: std::future::Future<Output = Result<U256>>,
{
    use crate::chain::position_value::{NATIVE, unexplained_drops};
    let mut extra = U256::ZERO;
    let mut detail = Vec::new();
    for (token, amount) in unexplained_drops(this, others, balances, position_tokens) {
        if token == NATIVE {
            return Err(Unmeasurable::uncounted_drop(
                "the Safe's native coin balance fell in the transaction's block with no record \
                 of where it went",
            ));
        }
        let priced = price(token, amount).await.map_err(|e| {
            Unmeasurable::uncounted_drop(format!(
                "token {token} left the Safe beyond its recorded transfers and could not be \
                 priced: {e}"
            ))
        })?;
        extra += priced;
        detail.push(serde_json::json!({
            "token": token.to_string(),
            "amount": amount.to_string(),
            "priced": priced.to_string(),
        }));
    }
    Ok((extra, detail))
}

/// The position tokens left out of an executed action's flows. Every path
/// here measures an executed call already matched to the module byte for
/// byte with a successful receipt (`executed_call_matches`, `status()`), so
/// the module verified its leaf at that block: the shared predicate's
/// `Executed` case, whatever rootfile is loaded today.
fn executed_exempt(calldata: &[u8]) -> Vec<alloy::primitives::Address> {
    use crate::chain::position_value::{Proven, exempt_position_tokens};
    exempt_position_tokens(calldata, Proven::Executed)
}

/// The contracts whose burned claim tickets the executed call may redeem: its management
/// instruction's call targets, only when it is one exact, matched `managePosition` call.
fn executed_issuers(calldata: &[u8]) -> Vec<alloy::primitives::Address> {
    crate::chain::position_value::redemption_issuers(calldata)
}

/// The Safe's flows in the executed transaction, counted the way the
/// watchdog counts them: every ERC-20 `Transfer` to or from the Safe in the
/// receipt, of any token, netted per token and priced. A flow is left out
/// only by this rule: a position token the call's signed instruction
/// declares that is not an affected token (`exempt`, see
/// [`flow_exempt_tokens`](crate::chain::position_value::flow_exempt_tokens)
/// for why that is safe), priced or not. A flow
/// that cannot be priced is never zero: a declared (affected) token is a
/// retried hold; anything else, or a transfer out of the Safe
/// with no amount (an NFT) that is not so left out, is a hold only a
/// re-measurement or the owner lifts. A burned claim ticket is valued by its payout only when its
/// contract is one of `issuers` (see
/// [`redemption_issuers`](crate::chain::position_value::redemption_issuers)). Returns the netted
/// flows and the count.
async fn count_safe_flows<F, Fut>(
    logs: &[alloy::rpc::types::Log],
    safe: alloy::primitives::Address,
    affected: &[alloy::primitives::Address],
    exempt: &[alloy::primitives::Address],
    issuers: &[alloy::primitives::Address],
    price: F,
    use_inflow: bool,
) -> std::result::Result<(Vec<(alloy::primitives::Address, U256, U256)>, CountedFlows), Unmeasurable>
where
    F: FnMut(alloy::primitives::Address, U256) -> Fut,
    Fut: std::future::Future<Output = std::result::Result<U256, Unpriced>>,
{
    use crate::chain::position_value::{
        count_flows, safe_token_flows, safe_transfer_tokens, unpriceable_outflow,
    };
    if let Some(token) = unpriceable_outflow(logs, safe, exempt, issuers) {
        return Err(Unmeasurable::uncounted_drop(format!(
            "token {token} left the Safe without an amount that can be priced"
        )));
    }
    let (tokens, _) = safe_transfer_tokens(logs, safe, issuers);
    let flows = safe_token_flows(logs, safe, &tokens);
    let counted = count_flows(&flows, exempt, use_inflow, price)
        .await
        .map_err(|(token, why)| {
            let reason = format!("flow token {token} could not be priced: {}", why.reason());
            if affected.contains(&token) {
                Unmeasurable::retryable(reason)
            } else {
                Unmeasurable::uncounted_drop(reason)
            }
        })?;
    Ok((flows, counted))
}

/// An action whose loss could not be measured. Zero loss and zero allowance,
/// so it never counts toward a trip; it is a per-position hold instead. A
/// retryable one keeps the inputs to measure it again later.
fn insert_unmeasured(
    ctx: &super::PipelineCtx,
    machine: &str,
    now: i64,
    ref_id: &str,
    inputs: &ManageInputs,
    why: &Unmeasurable,
) -> Result<()> {
    tracing::warn!(
        machine,
        ref_id,
        position_id = inputs.position_id,
        reason = why.reason,
        owner_reset_only = why.owner_reset_only,
        "manage action recorded UNMEASURED"
    );
    let detail = unmeasured_detail(inputs, why);
    insert_obs(
        ctx,
        machine,
        now,
        ref_id,
        UNMEASURED,
        U256::ZERO,
        U256::ZERO,
        detail,
    )
}

fn unmeasured_detail(inputs: &ManageInputs, why: &Unmeasurable) -> serde_json::Value {
    let mut detail = serde_json::json!({
        "position_id": inputs.position_id,
        "tx_block": inputs.tx_block,
        "reason": crate::redact::scrub(&why.reason),
        "owner_reset_only": why.owner_reset_only,
        "remeasure_only": why.remeasure_only,
    });
    if !why.owner_reset_only {
        detail["retry"] = serde_json::to_value(inputs).unwrap_or_default();
    }
    detail
}

/// The observation kind of an action whose loss could not be measured.
pub const UNMEASURED: &str = "unmeasured";
pub use crate::chain::block_tags::{CHECKED_ON_CHAIN, CHECKED_ON_CHAIN_NOTE};

/// A position on hold because an action on it could not be checked for loss.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmeasuredHold {
    pub position_id: String,
    /// The unmeasured action.
    pub ref_id: String,
    /// The action did not value the managed position itself: only an owner
    /// reset lifts this hold. Otherwise the hold also lifts when the action
    /// is re-measured successfully or a later action on the position is.
    pub owner_reset_only: bool,
    /// A balance drop no transfer explains could not be counted:
    /// only a successful re-measurement or an owner reset lifts this hold,
    /// never a later action on the position.
    pub remeasure_only: bool,
}

/// Positions on hold. Increases on them are refused; exits never are.
///
/// - A retryable hold lifts when the held action is re-measured
///   ([`remeasure_holds`], run before every policy check), when any later
///   action on the same position is measured, or on an owner reset. One
///   whose drop could not be counted (`remeasure_only`) does not lift on a
///   later action.
/// - An owner-reset-only hold lifts only on an owner reset.
pub fn unmeasured_holds(store: &Mutex<IndexerStore>, machine: &str) -> Result<Vec<UnmeasuredHold>> {
    let rows = store.lock().unwrap().bleed_observations_since(machine, 0)?;
    Ok(holds_from(&rows))
}

/// One deposit/withdrawal observation, placed on chain by its transaction's
/// block (rows record the block in `detail.tx_block`). Ordering by block, not
/// by recording time, keeps a late re-measurement of an OLDER action from
/// lifting a hold on a NEWER one.
struct ManageRow<'a> {
    row: &'a BleedObsRow,
    position_id: String,
    /// None: recorded before blocks were kept, or the block was unknown.
    tx_block: Option<u64>,
    unmeasured: bool,
    owner_reset_only: bool,
    remeasure_only: bool,
}

fn manage_rows(rows: &[BleedObsRow]) -> Vec<ManageRow<'_>> {
    rows.iter()
        .filter(|r| matches!(r.kind.as_str(), "increase" | "decrease" | UNMEASURED))
        .filter_map(|r| {
            let detail = serde_json::from_str::<serde_json::Value>(&r.detail_json).ok()?;
            Some(ManageRow {
                row: r,
                position_id: detail["position_id"].as_str()?.to_string(),
                // A row without a block sorts first (`None < Some`): it lifts
                // nothing and is lifted by any measurement that has a block.
                tx_block: detail["tx_block"].as_u64(),
                unmeasured: r.kind == UNMEASURED,
                owner_reset_only: detail["owner_reset_only"] == true,
                remeasure_only: detail["remeasure_only"] == true,
            })
        })
        .collect()
}

/// Retryable unmeasured rows not lifted by a measured action on the same
/// position in a LATER block. A `remeasure_only` row is never lifted that
/// way: only its own re-measurement (or an owner reset) removes it.
fn open_retryable<'a>(rows: &'a [ManageRow<'a>]) -> Vec<&'a ManageRow<'a>> {
    rows.iter()
        .filter(|h| h.unmeasured && !h.owner_reset_only)
        .filter(|h| {
            h.remeasure_only
                || !rows.iter().any(|m| {
                    !m.unmeasured && m.position_id == h.position_id && m.tx_block > h.tx_block
                })
        })
        .collect()
}

fn holds_from(rows: &[BleedObsRow]) -> Vec<UnmeasuredHold> {
    use std::collections::BTreeMap;
    let rows = manage_rows(rows);
    let latest = |acc: &mut BTreeMap<String, (Option<u64>, String)>, r: &ManageRow| {
        let e = acc
            .entry(r.position_id.clone())
            .or_insert((r.tx_block, r.row.ref_id.clone()));
        if r.tx_block >= e.0 {
            *e = (r.tx_block, r.row.ref_id.clone());
        }
    };
    let mut strict: BTreeMap<String, (Option<u64>, String)> = BTreeMap::new();
    for r in rows.iter().filter(|r| r.unmeasured && r.owner_reset_only) {
        latest(&mut strict, r);
    }
    let mut soft: BTreeMap<String, (Option<u64>, String)> = BTreeMap::new();
    let mut remeasure_only = std::collections::BTreeSet::new();
    for r in open_retryable(&rows) {
        latest(&mut soft, r);
        if r.remeasure_only {
            remeasure_only.insert(r.position_id.clone());
        }
    }
    let mut out: Vec<UnmeasuredHold> = strict
        .iter()
        .map(|(pid, (_, ref_id))| UnmeasuredHold {
            position_id: pid.clone(),
            ref_id: ref_id.clone(),
            owner_reset_only: true,
            remeasure_only: false,
        })
        .collect();
    out.extend(
        soft.into_iter()
            .filter(|(pid, _)| !strict.contains_key(pid))
            .map(|(position_id, (_, ref_id))| UnmeasuredHold {
                remeasure_only: remeasure_only.contains(&position_id),
                position_id,
                ref_id,
                owner_reset_only: false,
            }),
    );
    out
}

/// Try again to measure every retryable held action, and, at Orbit's poll
/// back-off, every retryable action a later one lifted ([`lifted_due`]). A success replaces the
/// unmeasured row with the measured observation, recorded at the time it is
/// re-measured (the action's own time is kept in `detail.tx_ts`), which lifts
/// the hold. Failures leave the hold in place.
pub async fn remeasure_holds(
    ctx: &super::PipelineCtx,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
) {
    remeasure_holds_at(ctx, machine, cfg, chrono::Utc::now().timestamp()).await
}

/// Retryable unmeasured actions a later measured action lifted: no
/// longer a hold, but their own loss is still unknown, so they are measured
/// again too, each at most once per Orbit's own poll back-off (the poll
/// interval, doubled after every failed try up to the poller's cap; the
/// tries are kept on the row). A success records the loss now, like any
/// re-measurement; an integrity problem or an uncounted drop found on the
/// way makes it a hold again.
fn lifted_due<'a>(rows: &'a [ManageRow<'a>], now: i64, interval_s: u64) -> Vec<&'a ManageRow<'a>> {
    let open: Vec<&str> = open_retryable(rows)
        .iter()
        .map(|r| r.row.ref_id.as_str())
        .collect();
    rows.iter()
        .filter(|r| r.unmeasured && !r.owner_reset_only && !open.contains(&r.row.ref_id.as_str()))
        .filter(|r| {
            let detail: serde_json::Value =
                serde_json::from_str(&r.row.detail_json).unwrap_or_default();
            // Never tried, or no readable record of the tries: due now (the
            // only safe reading; it can make a try sooner, never later).
            match (
                detail["retry_tries"].as_u64(),
                detail["retry_last_unix"].as_i64(),
            ) {
                (Some(tries), Some(last)) => {
                    let wait = crate::portfolio::poller::backoff_delay(
                        interval_s,
                        u32::try_from(tries).unwrap_or(u32::MAX),
                    );
                    now >= last.saturating_add(i64::try_from(wait).unwrap_or(i64::MAX))
                }
                _ => true,
            }
        })
        .collect()
}

async fn remeasure_holds_at(
    ctx: &super::PipelineCtx,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    now: i64,
) {
    let rows = match ctx
        .indexer
        .lock()
        .unwrap()
        .bleed_observations_since(machine, 0)
    {
        Ok(rows) => rows,
        Err(_) => return,
    };
    let manage = manage_rows(&rows);
    let open = open_retryable(&manage);
    let lifted = lifted_due(&manage, now, ctx.settings.mcp.poll_interval_s);
    let open_n = open.len();
    for (i, held) in open.into_iter().chain(lifted).enumerate() {
        let is_lifted = i >= open_n;
        let row = held.row;
        let Some(inputs) = serde_json::from_str::<serde_json::Value>(&row.detail_json)
            .ok()
            .and_then(|d| serde_json::from_value::<ManageInputs>(d["retry"].clone()).ok())
        else {
            continue;
        };
        // Recorded NOW, so a loss found late counts in the current window:
        // it may trip later, never not at all. The action's own time is kept.
        let measured = match measure_manage(ctx, cfg, &inputs, None, None).await {
            Err(why) if why.open && open_losses::waited(ctx, row, now) => {
                open_losses::checked_instead(ctx, machine, cfg, &inputs, row, now).await
            }
            measured => measured,
        };
        let replacement = match measured {
            Ok((loss, allowed, kind, mut detail)) => {
                detail["remeasured"] = serde_json::Value::Bool(true);
                detail["tx_ts"] = serde_json::json!(row.ts_unix);
                BleedObsRow {
                    machine: machine.to_string(),
                    ts_unix: now,
                    ref_id: row.ref_id.clone(),
                    kind: kind.to_string(),
                    realized_loss_raw: loss.to_string(),
                    max_allowed_loss_raw: allowed.to_string(),
                    detail_json: detail.to_string(),
                }
            }
            // The retry found an integrity problem (the hold becomes one only
            // the owner can lift), or an uncounted balance drop on a hold a
            // later action could have lifted (it becomes re-measure-only).
            Err(why) if why.owner_reset_only || (why.remeasure_only && !held.remeasure_only) => {
                BleedObsRow {
                    machine: machine.to_string(),
                    ts_unix: row.ts_unix,
                    ref_id: row.ref_id.clone(),
                    kind: UNMEASURED.to_string(),
                    realized_loss_raw: "0".into(),
                    max_allowed_loss_raw: "0".into(),
                    detail_json: unmeasured_detail(&inputs, &why).to_string(),
                }
            }
            // A lifted action that still can't be measured: count the try,
            // so the next one waits for the back-off.
            Err(why) if is_lifted => {
                let mut detail: serde_json::Value =
                    serde_json::from_str(&row.detail_json).unwrap_or_default();
                let tries = detail["retry_tries"]
                    .as_u64()
                    .map_or(1, |n| n.saturating_add(1));
                detail["retry_tries"] = serde_json::json!(tries);
                detail["retry_last_unix"] = serde_json::json!(now);
                tracing::debug!(
                    machine,
                    ref_id = row.ref_id,
                    reason = why.reason,
                    tries,
                    "lifted action still unmeasurable"
                );
                BleedObsRow {
                    detail_json: detail.to_string(),
                    ..row.clone()
                }
            }
            Err(why) => {
                tracing::debug!(
                    machine,
                    ref_id = row.ref_id,
                    reason = why.reason,
                    "held action still unmeasurable"
                );
                continue;
            }
        };
        // One transaction: the hold goes only if its replacement is in.
        let swapped = ctx
            .indexer
            .lock()
            .unwrap()
            .replace_unmeasured_observation(&replacement);
        if let Err(e) = swapped {
            tracing::warn!(machine, ref_id = row.ref_id, error = %e, "hold kept: its re-measurement could not be stored");
        }
    }
}

/// The loss formula both loss checks share, see
/// [`crate::chain::position_value::manage_loss`].
#[cfg(test)]
use crate::chain::position_value::manage_loss;

/// [`manage_loss_for`](crate::chain::position_value::manage_loss_for) (a
/// debt's change counted the other way round) plus what the Safe's
/// balances lost beyond every transfer, priced. That drop is loss
/// on a deposit AND on a withdrawal, in full: it never raises the allowance
/// and nothing in the position's value offsets it.
#[allow(clippy::too_many_arguments)]
fn manage_loss_counting(
    value_prev: U256,
    value_new: U256,
    outflow: U256,
    inflow: U256,
    unexplained: U256,
    inc_bps: U256,
    dec_bps: U256,
    is_debt: bool,
) -> (U256, U256, &'static str) {
    let (loss, allowed, kind) = crate::chain::position_value::manage_loss_for(
        value_prev, value_new, outflow, inflow, inc_bps, dec_bps, is_debt,
    );
    (loss.saturating_add(unexplained), allowed, kind)
}

/// The value before, from the simulation of this exact call: the module's
/// own `managePosition` return (`value` after, signed `change` vs before).
/// Only while the simulation's receipt is still valid for the transaction's
/// block — a sim from hours earlier (a veto window) says nothing about the
/// state the transaction met.
fn sim_value_before(sim: &crate::writes::SimulationResult, tx_block: u64) -> Option<U256> {
    if tx_block < sim.block || tx_block > sim.sim_receipt.expires_block {
        return None;
    }
    let expected = sim.expected.as_ref()?;
    let value: U256 = expected.value.parse().ok()?;
    match expected.change.strip_prefix('-') {
        // value_after = value_before − |change|
        Some(mag) => value.checked_add(mag.parse::<U256>().ok()?),
        None => value.checked_sub(expected.change.parse::<U256>().ok()?),
    }
}

/// Chain read first, the still-valid simulation second, otherwise nothing.
/// There is deliberately no third source: the last recorded event value is
/// not the value before this transaction.
fn choose_baseline(chain: Result<U256>, sim_before: Option<U256>) -> Option<(U256, &'static str)> {
    match (chain, sim_before) {
        (Ok(v), _) => Some((v, "chain_before_tx")),
        (Err(_), Some(v)) => Some((v, "simulation")),
        (Err(_), None) => None,
    }
}

fn insert_obs(
    ctx: &super::PipelineCtx,
    machine: &str,
    now: i64,
    ref_id: &str,
    kind: &str,
    loss: U256,
    allowed: U256,
    detail: serde_json::Value,
) -> Result<()> {
    tracing::info!(machine, ref_id, kind, loss = %loss, allowed = %allowed, "bleed observation recorded");
    ctx.indexer
        .lock()
        .unwrap()
        .insert_bleed_observation(&BleedObsRow {
            machine: machine.to_string(),
            ts_unix: now,
            ref_id: ref_id.to_string(),
            kind: kind.to_string(),
            realized_loss_raw: loss.to_string(),
            max_allowed_loss_raw: allowed.to_string(),
            detail_json: detail.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::bleed::CircuitBreaker;

    fn obs_row(machine: &str, ts: i64, ref_id: &str, loss: u64, allowed: u64) -> BleedObsRow {
        BleedObsRow {
            machine: machine.into(),
            ts_unix: ts,
            ref_id: ref_id.into(),
            kind: "swap".into(),
            realized_loss_raw: loss.to_string(),
            max_allowed_loss_raw: allowed.to_string(),
            detail_json: "{}".into(),
        }
    }

    /// Trip bookkeeping: fresh trip persists; non-escalated auto-clears when
    /// the window slides clean; a re-trip within the escalation window is
    /// escalated and does NOT auto-clear — owner reset required.
    #[test]
    fn trip_escalation_and_reset_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        let params = CircuitBreaker::default(); // threshold 0.5, 3 strikes, window 20×cooldown
        let m = "demo";
        let cooldown = 60; // window 1200 s
        let t0 = 1_800_000_000i64;

        // Three bleeding observations → trip (not escalated: no prior trip).
        for (i, ts) in [t0, t0 + 10, t0 + 20].iter().enumerate() {
            store
                .lock()
                .unwrap()
                .insert_bleed_observation(&obs_row(m, *ts, &format!("a{i}"), 60, 100))
                .unwrap();
        }
        let s1 = current_status(&store, m, &params, cooldown, None, t0 + 30).unwrap();
        assert!(s1.state.is_tripped());
        assert!(!s1.owner_reset_required);

        // Window slides clean → auto reset.
        let s2 = current_status(&store, m, &params, cooldown, None, t0 + 2_000).unwrap();
        assert!(
            !s2.state.is_tripped(),
            "non-escalated trip must auto-clear on a clean window"
        );
        let trip1 = store
            .lock()
            .unwrap()
            .latest_breaker_trip(m)
            .unwrap()
            .unwrap();
        assert_eq!(trip1.cleared_by.as_deref(), Some("auto"));

        // Re-trip within 24 h → escalated.
        for (i, ts) in [t0 + 3_000, t0 + 3_010, t0 + 3_020].iter().enumerate() {
            store
                .lock()
                .unwrap()
                .insert_bleed_observation(&obs_row(m, *ts, &format!("b{i}"), 60, 100))
                .unwrap();
        }
        let s3 = current_status(&store, m, &params, cooldown, None, t0 + 3_030).unwrap();
        assert!(s3.state.is_tripped());
        assert!(
            s3.owner_reset_required,
            "re-trip within the escalation window must escalate"
        );

        // Even with a clean window, the escalated trip stays in force…
        let s4 = current_status(&store, m, &params, cooldown, None, t0 + 10_000).unwrap();
        assert!(s4.state.is_tripped(), "escalated trips never auto-clear");
        assert!(s4.owner_reset_required);

        // …until the owner resets it.
        assert!(owner_reset(&store, m, t0 + 10_100).unwrap());
        let s5 = current_status(&store, m, &params, cooldown, None, t0 + 10_200).unwrap();
        assert!(!s5.state.is_tripped());
        let trip2 = store
            .lock()
            .unwrap()
            .latest_breaker_trip(m)
            .unwrap()
            .unwrap();
        assert_eq!(trip2.cleared_by.as_deref(), Some("owner"));
    }

    fn sim_at(
        block: u64,
        expires: u64,
        value: &str,
        change: &str,
    ) -> crate::writes::SimulationResult {
        crate::writes::SimulationResult {
            core_writer: None,
            gas_budget: None,
            fork_state: None,
            fork_state_note: None,
            sim_receipt: crate::writes::SimReceipt {
                id: "sim_r3".into(),
                issued_block: block,
                expires_block: expires,
            },
            success: true,
            operating_mode: "WALLED".into(),
            block,
            backend: "fork".into(),
            gas_estimate: None,
            expected: Some(crate::writes::simulate::ExpectedChange {
                value: value.into(),
                change: change.into(),
            }),
            balance_diffs: vec![],
            error: None,
            backend_override_ignored: None,
            sim_backend_fallback_from: None,
            fidelity_note: None,
            call: crate::writes::simulate::CallEcho {
                from: "0x".into(),
                to: "0x".into(),
                data: "0x".into(),
                value: "0".into(),
            },
            policy: None,
            timings: None,
            ready_to_execute: None,
            next: None,
        }
    }

    /// A price move between two actions is not a loss. Last recorded value 1000;
    /// the price then fell 2%, so the position was worth 980 just before a 100
    /// top-up that lands it at 1080. Measured against the value before the
    /// transaction, nothing was lost.
    #[test]
    fn a_price_move_between_actions_is_not_a_loss() {
        // Accounting units, scaled like real raw amounts.
        let u = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        let bps = U256::from(50u64);
        let (loss, allowed, kind) = manage_loss(u(980), u(1080), u(100), u(0), bps, bps);
        assert_eq!((loss, kind), (u(0), "increase"));
        assert!(!allowed.is_zero());
        let (stale_loss, ..) = manage_loss(u(1000), u(1080), u(100), u(0), bps, bps);
        assert_eq!(
            stale_loss,
            u(20),
            "the defect the pre-transaction value removes"
        );
        // A real loss is still measured: 100 paid in, only 99 of value gained.
        let (real, ..) = manage_loss(u(980), u(1079), u(100), u(0), bps, bps);
        assert_eq!(real, u(1));
        // Withdrawal: 500 out of 1000 received as 497.
        let (loss, _, kind) = manage_loss(u(1000), u(500), u(0), u(497), bps, bps);
        assert_eq!((loss, kind), (u(3), "decrease"));
    }

    /// Chain first, a still-valid simulation second, otherwise
    /// nothing — never a recorded event value.
    #[test]
    fn the_baseline_is_the_chain_then_a_valid_simulation_then_nothing() {
        let err = || Err(Error::Rpc("no state".into()));
        assert_eq!(
            choose_baseline(Ok(U256::from(5u64)), Some(U256::from(9u64))),
            Some((U256::from(5u64), "chain_before_tx"))
        );
        assert_eq!(
            choose_baseline(err(), Some(U256::from(9u64))),
            Some((U256::from(9u64), "simulation"))
        );
        assert_eq!(choose_baseline(err(), None), None);

        // value after 1080, change +100 → before 980; change −20 → before 1100.
        let sim = sim_at(100, 120, "1080", "100");
        assert_eq!(sim_value_before(&sim, 101), Some(U256::from(980u64)));
        assert_eq!(
            sim_value_before(&sim_at(100, 120, "1080", "-20"), 120),
            Some(U256::from(1100u64))
        );
        // Outside the receipt's validity the simulation says nothing.
        assert_eq!(sim_value_before(&sim, 121), None);
        assert_eq!(sim_value_before(&sim, 99), None);
    }

    /// A test oracle: 1 token unit = `per_unit` accounting units, except
    /// `unpriceable`, which has no price.
    fn oracle(
        per_unit: u64,
        unpriceable: alloy::primitives::Address,
    ) -> impl FnMut(alloy::primitives::Address, U256) -> std::future::Ready<Result<U256>> {
        move |token, amount| {
            std::future::ready(if token == unpriceable {
                Err(Error::Rpc("no feed".into()))
            } else {
                Ok(amount * U256::from(per_unit))
            })
        }
    }

    fn transfer_log(
        token: alloy::primitives::Address,
        from: alloy::primitives::Address,
        to: alloy::primitives::Address,
        value: u64,
    ) -> alloy::rpc::types::Log {
        let data = IERC20::Transfer {
            from,
            to,
            value: U256::from(value),
        };
        alloy::rpc::types::Log {
            inner: alloy::primitives::Log {
                address: token,
                data: alloy::sol_types::SolEvent::encode_log_data(&data),
            },
            ..Default::default()
        }
    }

    fn priced(
        no_route: &'static [alloy::primitives::Address],
        other: &'static [alloy::primitives::Address],
    ) -> impl FnMut(
        alloy::primitives::Address,
        U256,
    ) -> std::future::Ready<std::result::Result<U256, Unpriced>> {
        move |token, amount| {
            std::future::ready(if no_route.contains(&token) {
                Err(Unpriced::NoRoute)
            } else if other.contains(&token) {
                Err(Unpriced::Other("decimals".into()))
            } else {
                Ok(amount)
            })
        }
    }
    fn nft_log(
        nft: alloy::primitives::Address,
        from: alloy::primitives::Address,
        to: alloy::primitives::Address,
    ) -> alloy::rpc::types::Log {
        use alloy::sol_types::SolEvent as _;
        alloy::rpc::types::Log {
            inner: alloy::primitives::Log {
                address: nft,
                data: alloy::primitives::LogData::new_unchecked(
                    vec![
                        IERC20::Transfer::SIGNATURE_HASH,
                        from.into_word(),
                        to.into_word(),
                        alloy::primitives::B256::with_last_byte(9),
                    ],
                    Default::default(),
                ),
            },
            ..Default::default()
        }
    }
    const SAFE: alloy::primitives::Address = alloy::primitives::Address::repeat_byte(0x5a);
    const POOL: alloy::primitives::Address = alloy::primitives::Address::repeat_byte(0x77);
    const AFF: alloy::primitives::Address = alloy::primitives::Address::repeat_byte(1);
    const POS: alloy::primitives::Address = alloy::primitives::Address::repeat_byte(2);
    const SHARE: alloy::primitives::Address = alloy::primitives::Address::repeat_byte(3);
    const UND: alloy::primitives::Address = alloy::primitives::Address::repeat_byte(4);
    const NFT: alloy::primitives::Address = alloy::primitives::Address::repeat_byte(5);

    /// Every Safe flow counts, netted per token, whether the call declares it
    /// or not. Only one case is left out: a position token the signed instruction declares that is not an
    /// affected token, priced or not.
    #[tokio::test]
    async fn every_safe_flow_counts_and_only_98s_case_is_left_out() {
        let logs = [
            transfer_log(AFF, SAFE, POOL, 100),
            transfer_log(AFF, POOL, SAFE, 40),
            transfer_log(POS, SAFE, POOL, 50),
            transfer_log(SHARE, POOL, SAFE, 30),
            transfer_log(UND, SAFE, POOL, 20),
            transfer_log(UND, POOL, POOL, 999),
        ];
        let (flows, counted) = count_safe_flows(
            &logs,
            SAFE,
            &[AFF],
            &[POS, SHARE],
            &[],
            priced(&[SHARE], &[]),
            true,
        )
        .await
        .expect("counted");
        assert_eq!(flows.len(), 4, "{flows:?}");
        assert_eq!(
            counted,
            CountedFlows {
                outflow: U256::from(60 + 20),
                inflow: U256::ZERO,
                left_out: vec![POS, SHARE],
            }
        );
        // The undeclared 20 shows as loss on a deposit whose value grew only
        // by the 60 it paid in.
        let (loss, _, kind) = manage_loss_counting(
            U256::from(1_000),
            U256::from(1_060),
            counted.outflow,
            counted.inflow,
            U256::ZERO,
            U256::from(50),
            U256::from(50),
            false,
        );
        assert_eq!((loss, kind), (U256::from(20), "increase"));
    }

    /// The aToken shape: a receipt token the oracle prices,
    /// declared as the position and not affected, burned on a withdrawal. It
    /// is the position's value, so it is not counted again: no false loss.
    #[tokio::test]
    async fn a_priced_receipt_token_burned_on_a_withdrawal_is_no_loss() {
        let logs = [
            transfer_log(POS, SAFE, alloy::primitives::Address::ZERO, 100),
            transfer_log(AFF, POOL, SAFE, 100),
        ];
        let (_, counted) =
            count_safe_flows(&logs, SAFE, &[AFF], &[POS], &[], priced(&[], &[]), true)
                .await
                .expect("counted");
        assert_eq!(counted.left_out, vec![POS]);
        assert_eq!(
            (counted.outflow, counted.inflow),
            (U256::ZERO, U256::from(100))
        );
        let (loss, _, kind) = manage_loss_counting(
            U256::from(1_000),
            U256::from(900),
            counted.outflow,
            counted.inflow,
            U256::ZERO,
            U256::from(50),
            U256::from(50),
            false,
        );
        assert_eq!((loss, kind), (U256::ZERO, "decrease"));
    }

    /// A token that is both a declared position token and an affected token
    /// is a flow: never exempt, and counted.
    #[tokio::test]
    async fn a_token_both_declared_and_affected_is_counted() {
        use alloy::sol_types::SolCall as _;
        let mut call = IMakinaXModule::managePositionCall::abi_decode(&aave_call()).unwrap();
        call.acct.positionTokens = vec![AFF, POS];
        call.mgmt.affectedTokens = vec![AFF];
        let exempt = crate::chain::position_value::flow_exempt_tokens(&call.abi_encode());
        assert_eq!(exempt, vec![POS]);
        let (_, counted) = count_safe_flows(
            &[transfer_log(AFF, SAFE, POOL, 70)],
            SAFE,
            &[AFF],
            &exempt,
            &[],
            priced(&[], &[]),
            true,
        )
        .await
        .expect("counted");
        assert_eq!(counted.outflow, U256::from(70));
        assert!(counted.left_out.is_empty());
    }

    /// The call's instruction for a library action, with its proof.
    fn rooted_ix(a: &crate::instructions::Action) -> IMakinaXModule::Instruction {
        let ix = &a.instruction;
        IMakinaXModule::Instruction {
            positionId: ix.position_id,
            isDebt: ix.is_debt,
            groupId: ix.group_id,
            instructionType: a.kind.as_u8(),
            affectedTokens: ix.affected_tokens.clone(),
            positionTokens: ix.position_tokens.clone(),
            commands: ix.commands.clone(),
            state: ix.state.clone(),
            stateBitmap: ix.bitmap.to::<u128>(),
            merkleProof: a.proof.clone(),
        }
    }

    /// The leaf recomputed from a call's own instruction is the
    /// module's leaf (the transpiler's preimage, position tokens included)
    /// for every action of a real rootfile, and its proof folds to the root.
    #[tokio::test]
    async fn the_recomputed_leaf_is_the_rootfiles_leaf() {
        let (_, ctx) = ctx_with_aave_library().await;
        let lib = ctx.lib("demo").unwrap();
        assert!(lib.count() > 0);
        for a in lib.iter() {
            let leaf = crate::chain::position_value::instruction_leaf(&rooted_ix(a));
            assert_eq!(leaf, a.leaf_hash, "{}", a.qualified_name);
            assert!(crate::chain::position_value::folds_to_root(
                leaf,
                &a.proof,
                lib.root()
            ));
        }
    }

    /// Only a position token of an instruction whose proof folds
    /// to the loaded root is left out. The same token named by an instruction
    /// that is not the rooted one (edited, or under another root) is not.
    #[tokio::test]
    async fn only_a_rooted_instructions_position_token_is_left_out() {
        use crate::chain::position_value::rooted_exempt_tokens;
        use alloy::sol_types::SolCall as _;
        let (_, ctx) = ctx_with_aave_library().await;
        let lib = ctx.lib("demo").unwrap();
        let mgmt = rooted_ix(lib.get("aavev3.add_collateral.USDC").unwrap());
        let acct = rooted_ix(lib.get("aavev3.account.USDC").unwrap());
        let a_usdc: alloy::primitives::Address = "0x98c23e9d8f34fefb1b7bd6a91b7ff122f4e16f5c"
            .parse()
            .unwrap();
        let call = |mgmt: &IMakinaXModule::Instruction, acct: &IMakinaXModule::Instruction| {
            IMakinaXModule::managePositionCall {
                mgmt: mgmt.clone(),
                acct: acct.clone(),
            }
            .abi_encode()
        };
        assert_eq!(
            rooted_exempt_tokens(&call(&mgmt, &acct), lib.root()),
            vec![a_usdc]
        );
        // Under another root, or no rootfile: nothing is left out.
        let other = alloy::primitives::B256::repeat_byte(7);
        assert!(rooted_exempt_tokens(&call(&mgmt, &acct), other).is_empty());
        assert!(rooted_exempt_tokens(&call(&mgmt, &acct), Default::default()).is_empty());
        // A position token added to an instruction (not the signed leaf).
        let mut edited = mgmt.clone();
        edited.positionTokens = vec![POS];
        let exempt = rooted_exempt_tokens(&call(&edited, &acct), lib.root());
        assert_eq!(
            exempt,
            vec![a_usdc],
            "the unrooted instruction adds nothing"
        );
        // The real token named only by an unrooted instruction.
        let mut forged = acct.clone();
        forged.positionTokens = vec![a_usdc, POS];
        assert!(rooted_exempt_tokens(&call(&mgmt, &forged), lib.root()).is_empty());
        assert!(
            crate::chain::position_value::flow_exempt_tokens(&call(&mgmt, &forged))
                .contains(&a_usdc)
        );
        // And it is then counted like any flow.
        let (_, counted) = count_safe_flows(
            &[transfer_log(a_usdc, SAFE, POOL, 10)],
            SAFE,
            &[],
            &rooted_exempt_tokens(&call(&mgmt, &forged), lib.root()),
            &[],
            priced(&[], &[]),
            true,
        )
        .await
        .unwrap();
        assert_eq!(counted.outflow, U256::from(10));
    }

    /// An executed action re-measured after the owner changed
    /// the root. The module checked its leaf against the root in force at
    /// its block, so the exemption must not depend on today's rootfile: an
    /// Aave withdrawal re-measured later gives no false loss.
    #[tokio::test]
    async fn a_remeasure_after_a_root_change_keeps_the_exemption() {
        use alloy::sol_types::SolCall as _;
        let (_, mut ctx) = ctx_with_aave_library().await;
        let (mgmt, acct) = {
            let lib = ctx.lib("demo").unwrap();
            (
                rooted_ix(lib.get("aavev3.withdraw_collateral.USDC").unwrap()),
                rooted_ix(lib.get("aavev3.account.USDC").unwrap()),
            )
        };
        let calldata = IMakinaXModule::managePositionCall { mgmt, acct }.abi_encode();
        // The owner's permission edit: another rootfile is loaded now.
        let other =
            crate::instructions::InstructionLibrary::load(&crate::settings::RootfileSource::Local(
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/uniswap-x-filler-20260617.toml"
                )
                .into(),
            ))
            .await
            .unwrap();
        assert_ne!(other.root(), ctx.lib("demo").unwrap().root());
        ctx.libraries = std::sync::Arc::new([("demo".to_string(), other)].into_iter().collect());
        let a_usdc: alloy::primitives::Address = "0x98c23e9d8f34fefb1b7bd6a91b7ff122f4e16f5c"
            .parse()
            .unwrap();
        let usdc: alloy::primitives::Address = "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"
            .parse()
            .unwrap();
        let exempt = executed_exempt(&calldata);
        assert_eq!(exempt, vec![a_usdc]);
        let logs = [
            transfer_log(a_usdc, SAFE, alloy::primitives::Address::ZERO, 1_000),
            transfer_log(usdc, POOL, SAFE, 1_000),
        ];
        let (_, counted) =
            count_safe_flows(&logs, SAFE, &[usdc], &exempt, &[], priced(&[], &[]), true)
                .await
                .unwrap();
        let (loss, _, _) = manage_loss_counting(
            U256::from(5_000),
            U256::from(4_000),
            counted.outflow,
            counted.inflow,
            U256::ZERO,
            U256::from(50),
            U256::from(50),
            false,
        );
        assert_eq!(loss, U256::ZERO);
    }

    /// Only the flows the formula uses are priced. A deposit
    /// never credits what comes in, so an unpriceable inflow (a reward or
    /// points token) cannot block it; on a withdrawal the proceeds count, so
    /// an unpriceable one keeps the conservative hold.
    #[tokio::test]
    async fn an_unpriceable_inflow_blocks_only_a_withdrawal() {
        let logs = [
            transfer_log(AFF, SAFE, POOL, 100),
            transfer_log(UND, POOL, SAFE, 5),
        ];
        let (_, counted) =
            count_safe_flows(&logs, SAFE, &[AFF], &[], &[], priced(&[UND], &[]), false)
                .await
                .expect("a deposit is valued");
        assert_eq!(
            (counted.outflow, counted.inflow),
            (U256::from(100), U256::ZERO)
        );
        let why = count_safe_flows(&logs, SAFE, &[AFF], &[], &[], priced(&[UND], &[]), true)
            .await
            .expect_err("held");
        assert!(why.remeasure_only, "{why:?}");
        // An unpriceable OUTFLOW blocks a deposit.
        let out = [transfer_log(UND, SAFE, POOL, 5)];
        assert!(
            count_safe_flows(&out, SAFE, &[AFF], &[], &[], priced(&[UND], &[]), false)
                .await
                .is_err()
        );
    }

    /// An ERC-1155 transfer out of the Safe has no
    /// amount that can be priced: a hold, unless it is a rooted, declared,
    /// non-affected position token. Shared with the watchdog.
    #[tokio::test]
    async fn an_erc1155_transfer_out_holds_unless_it_is_the_position() {
        use alloy::primitives::{LogData, keccak256};
        let log = |sig: &str| alloy::rpc::types::Log {
            inner: alloy::primitives::Log {
                address: NFT,
                data: LogData::new_unchecked(
                    vec![
                        keccak256(sig),
                        POOL.into_word(),
                        SAFE.into_word(),
                        POOL.into_word(),
                    ],
                    vec![0u8; 64].into(),
                ),
            },
            ..Default::default()
        };
        for sig in [
            "TransferSingle(address,address,address,uint256,uint256)",
            "TransferBatch(address,address,address,uint256[],uint256[])",
        ] {
            let why = count_safe_flows(&[log(sig)], SAFE, &[AFF], &[], &[], priced(&[], &[]), true)
                .await
                .expect_err("held");
            assert!(why.remeasure_only, "{sig}: {why:?}");
            assert!(
                count_safe_flows(
                    &[log(sig)],
                    SAFE,
                    &[AFF],
                    &[NFT],
                    &[],
                    priced(&[], &[]),
                    true
                )
                .await
                .is_ok(),
                "{sig}"
            );
        }
    }

    /// A flow that cannot be priced is never zero.
    #[tokio::test]
    async fn an_unpriceable_flow_is_a_hold_never_zero() {
        let out = |t| [transfer_log(t, SAFE, POOL, 10)];
        // Declared (affected), no price: retried.
        let why = count_safe_flows(&out(AFF), SAFE, &[AFF], &[], &[], priced(&[AFF], &[]), true)
            .await
            .expect_err("held");
        assert!(!why.owner_reset_only && !why.remeasure_only, "{why:?}");
        let why = count_safe_flows(&out(AFF), SAFE, &[AFF], &[], &[], priced(&[], &[AFF]), true)
            .await
            .expect_err("held");
        assert!(!why.remeasure_only, "{why:?}");
        // Undeclared, no route or another failure: only a re-measurement or
        // the owner lifts it.
        for (none, other) in [(&[UND][..], &[][..]), (&[][..], &[UND][..])] {
            let none: &'static [_] = if none.is_empty() { &[] } else { &[UND] };
            let other: &'static [_] = if other.is_empty() { &[] } else { &[UND] };
            let why =
                count_safe_flows(&out(UND), SAFE, &[AFF], &[], &[], priced(none, other), true)
                    .await
                    .expect_err("held");
            assert!(why.remeasure_only && !why.owner_reset_only, "{why:?}");
        }
        // A declared, unaffected position token is never priced at all.
        assert!(
            count_safe_flows(
                &out(SHARE),
                SAFE,
                &[AFF],
                &[SHARE],
                &[],
                priced(&[], &[SHARE]),
                true
            )
            .await
            .is_ok()
        );
        // An NFT out: left out only when it is such a position token.
        let nft_out = [nft_log(NFT, SAFE, POOL)];
        assert!(
            count_safe_flows(&nft_out, SAFE, &[AFF], &[NFT], &[], priced(&[], &[]), true)
                .await
                .is_ok()
        );
        let why = count_safe_flows(&nft_out, SAFE, &[AFF], &[], &[], priced(&[], &[]), true)
            .await
            .expect_err("held");
        assert!(why.remeasure_only, "{why:?}");
        // Coming in with no amount is never a loss.
        assert!(
            count_safe_flows(
                &[nft_log(NFT, POOL, SAFE)],
                SAFE,
                &[],
                &[],
                &[],
                priced(&[], &[]),
                true
            )
            .await
            .is_ok()
        );
    }

    /// The declared sDAI shares are left out (priced or not); everything else the address moved
    /// counts.
    #[tokio::test]
    async fn the_real_vault_receipts_count_every_other_flow() {
        use alloy::primitives::Address;
        let logs = |json: &str| {
            serde_json::from_str::<alloy::rpc::types::TransactionReceipt>(json)
                .unwrap()
                .inner
                .logs()
                .to_vec()
        };
        let addr = |s: &str| s.parse::<Address>().unwrap();
        let sdai = addr("0x83f20f44975d03b1b09e64809b757c47f942beea");
        let usdc = addr("0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48");
        let dai = addr("0x6b175474e89094c44da98b954eedeac495271d0f");
        let one_to_one = |_: Address, amount: U256| std::future::ready(Ok::<_, Unpriced>(amount));
        let deposit = logs(include_str!(
            "../../tests/fixtures/real/vault/deposit_receipt.json"
        ));
        let safe = addr("0x49719d256a5ea16bfa579ea16e95bea9fa41a452");
        let (_, counted) =
            count_safe_flows(&deposit, safe, &[usdc], &[sdai], &[], one_to_one, true)
                .await
                .unwrap();
        assert_eq!(counted.outflow, U256::from(50_000_000u64));
        assert_eq!(counted.inflow, U256::ZERO, "the shares are not counted");
        assert_eq!(counted.left_out, vec![sdai]);
        // Not declared: the shares are an ordinary (priced) flow.
        let (_, counted) = count_safe_flows(&deposit, safe, &[usdc], &[], &[], one_to_one, true)
            .await
            .unwrap();
        assert!(!counted.inflow.is_zero());
        let withdraw = logs(include_str!(
            "../../tests/fixtures/real/vault/withdraw_receipt.json"
        ));
        let safe = addr("0x006d0e0d006109f0020f3050000a713780b7b000");
        let (_, counted) =
            count_safe_flows(&withdraw, safe, &[dai], &[sdai], &[], one_to_one, true)
                .await
                .unwrap();
        // The DAI that came in and went straight out again nets per token.
        assert_eq!(counted.inflow, U256::from(287_911_588_356u64));
        assert_eq!(counted.outflow, U256::ZERO);
    }

    /// A withdrawal that receives its full amount but
    /// pays the lost part out of the Safe in the same transaction; the outflow
    /// counts.
    #[test]
    fn a_withdrawal_that_also_pays_out_counts_what_it_paid() {
        let u = U256::from;
        let (loss, _, kind) =
            manage_loss_counting(u(1_000), u(900), u(10), u(100), u(0), u(50), u(50), false);
        assert_eq!((loss, kind), (u(10), "decrease"));
    }

    /// Block-level balances never make an owner-reset-only hold in
    /// normal operation. Other transactions in the same block are explained
    /// by their own logs; any drop left over is priced as loss; a native or
    /// unpriceable leftover is a retryable hold.
    #[tokio::test]
    async fn the_blocks_balances_are_accounted_not_held() {
        use crate::chain::position_value::NATIVE;
        let usdc = alloy::primitives::Address::repeat_byte(1);
        let steth = alloy::primitives::Address::repeat_byte(3);
        let nofeed = alloy::primitives::Address::repeat_byte(4);
        let u = |v: u64| U256::from(v);
        let none = alloy::primitives::Address::repeat_byte(0xee);

        // The owner sent 30 USDC from the Safe in the same block: explained
        // by that transaction's own logs — no hold, nothing extra priced.
        let this = [(usdc, u(0), u(100))];
        let others = [(usdc, u(0), u(30))];
        let balances = [(NATIVE, u(5), u(5)), (usdc, u(1000), u(870))];
        let (extra, detail) = account_unexplained(&this, &others, &balances, &[], oracle(2, none))
            .await
            .expect("measured, no hold");
        assert_eq!(extra, U256::ZERO);
        assert!(detail.is_empty(), "{detail:?}");

        // A rebasing token: the balance moved 1 wei more than its Transfer.
        // Priced at the transaction's block (~0) and counted, never held.
        let this = [(steth, u(0), u(100))];
        let balances = [(NATIVE, u(5), u(5)), (steth, u(1000), u(899))];
        let (extra, detail) = account_unexplained(&this, &[], &balances, &[], oracle(2, none))
            .await
            .expect("measured, no hold");
        assert_eq!(extra, u(2), "1 wei at 2 per unit");
        assert_eq!(detail.len(), 1, "{detail:?}");
        assert_eq!(detail[0]["amount"], "1");
        assert_eq!(detail[0]["priced"], "2");

        // A hidden drain of a declared token is loss, not a hold.
        let balances = [(usdc, u(1000), u(800))];
        let (extra, _) = account_unexplained(
            &[(usdc, u(0), u(100))],
            &[],
            &balances,
            &[],
            oracle(3, none),
        )
        .await
        .expect("measured, no hold");
        assert_eq!(extra, u(300));

        // Native left with no log: a retryable hold, not an owner-reset one.
        let balances = [(NATIVE, u(5), u(4))];
        let why = account_unexplained(&[], &[], &balances, &[], oracle(1, none))
            .await
            .expect_err("held");
        assert!(!why.owner_reset_only, "{why:?}");
        assert!(
            why.remeasure_only,
            "a later action must not lift it: {why:?}"
        );

        // A leftover drop that cannot be priced: a retryable hold.
        let balances = [(NATIVE, u(5), u(5)), (nofeed, u(10), u(9))];
        let why = account_unexplained(&[], &[], &balances, &[], oracle(1, nofeed))
            .await
            .expect_err("held");
        assert!(!why.owner_reset_only, "{why:?}");
        assert!(
            why.remeasure_only,
            "a later action must not lift it: {why:?}"
        );
    }

    /// A same-block outflow from ANOTHER
    /// transaction explains only its own amount. When it coincides with a
    /// real hidden drain by the checked call, the drain still counts as loss
    /// in full — on a deposit and on a withdrawal — and never raises the
    /// allowance.
    #[tokio::test]
    async fn a_same_block_outflow_never_hides_the_checked_calls_loss() {
        let usdc = alloy::primitives::Address::repeat_byte(1);
        let none = alloy::primitives::Address::repeat_byte(0xee);
        let u = |v: u64| U256::from(v);
        // The checked call logs 100 out but also drains 40 with no log; an
        // attacker's transaction in the same block logs exactly 40 out.
        let this = [(usdc, u(0), u(100))];
        let attacker = [(usdc, u(0), u(40))];
        let balances = [(usdc, u(1000), u(1000 - 100 - 40 - 40))];
        let (extra, detail) =
            account_unexplained(&this, &attacker, &balances, &[], oracle(1, none))
                .await
                .expect("counted, not held");
        assert_eq!(extra, u(40), "{detail:?}");
        // Deposit: value rose by exactly the 100 paid in. Loss = the drain.
        let bps = u(50);
        let (loss, allowed, kind) =
            manage_loss_counting(u(0), u(100), u(100), u(0), extra, bps, bps, false);
        assert_eq!((loss, kind), (u(40), "increase"));
        assert_eq!(allowed, manage_loss(u(0), u(100), u(100), u(0), bps, bps).1);
        // Withdrawal: value fell by exactly the 100 received. Loss = the drain.
        let (loss, allowed, kind) =
            manage_loss_counting(u(100), u(0), u(0), u(100), extra, bps, bps, false);
        assert_eq!((loss, kind), (u(40), "decrease"));
        assert_eq!(allowed, manage_loss(u(100), u(0), u(0), u(100), bps, bps).1);
    }

    /// A hold for a drop that could not be
    /// counted lifts only on its own successful re-measurement or an owner
    /// reset — never on a later measured action.
    #[test]
    fn an_uncounted_drop_hold_is_not_lifted_by_a_later_action() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        let row = |r: &str, kind: &str, block: u64, remeasure_only: bool| BleedObsRow {
            machine: "demo".into(),
            ts_unix: block as i64,
            ref_id: r.into(),
            kind: kind.into(),
            realized_loss_raw: "0".into(),
            max_allowed_loss_raw: "0".into(),
            detail_json: serde_json::json!({
                "position_id": "7", "tx_block": block, "owner_reset_only": false,
                "remeasure_only": remeasure_only
            })
            .to_string(),
        };
        let put = |r: BleedObsRow| store.lock().unwrap().insert_bleed_observation(&r).unwrap();
        let held = || unmeasured_holds(&store, "demo").unwrap();
        put(row("drain", UNMEASURED, 10, true));
        put(row("later", "decrease", 20, false));
        assert_eq!(
            held(),
            vec![UnmeasuredHold {
                position_id: "7".into(),
                ref_id: "drain".into(),
                owner_reset_only: false,
                remeasure_only: true,
            }]
        );
        // Still retried before each check.
        let rows = store
            .lock()
            .unwrap()
            .bleed_observations_since("demo", 0)
            .unwrap();
        assert_eq!(open_retryable(&manage_rows(&rows)).len(), 1);
        // Its own re-measurement replaces it and lifts it.
        store
            .lock()
            .unwrap()
            .replace_unmeasured_observation(&row("drain", "increase", 10, false))
            .unwrap();
        assert!(held().is_empty());
        // An owner reset lifts it too.
        put(row("drain2", UNMEASURED, 30, true));
        put(row("later2", "decrease", 40, false));
        assert_eq!(held().len(), 1);
        assert!(owner_reset(&store, "demo", 50).unwrap());
        assert!(held().is_empty());
    }

    /// An owner-reset-only hold stays for a transaction that is not
    /// the checked call.
    #[test]
    fn a_different_transaction_than_the_checked_call_is_an_integrity_hold() {
        let module = alloy::primitives::Address::repeat_byte(0x11);
        let call = [1u8, 2, 3];
        assert!(executed_call_matches(Some(module), &call, module, &call).is_ok());
        for (to, input) in [
            (
                Some(alloy::primitives::Address::repeat_byte(0x12)),
                &call[..],
            ),
            (None, &call[..]),
            (Some(module), &[1u8, 2, 4][..]),
        ] {
            let why = executed_call_matches(to, input, module, &call).expect_err("held");
            assert!(why.owner_reset_only, "{why:?}");
        }
    }

    const AAVE_USDC: &str = "190354774460700706313461980309120708444";

    /// An offline ctx (dead RPC) whose library is the mainnet Aave fixture,
    /// which pairs an accounting instruction with the USDC supply position.
    /// An RPC that ignores block tags (HyperEVM's) never feeds Orbit's own
    /// check: the measurement needs the Safe's balances just before the
    /// transaction, which such a node cannot give, so it is held for a
    /// retry with the plain reason, never measured from today's state.
    #[tokio::test]
    async fn an_rpc_that_ignores_block_tags_is_never_measured_from() {
        use alloy::sol_types::SolCall as _;
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(|axum::Json(req): axum::Json<serde_json::Value>| async move {
                let result = match req["method"].as_str().unwrap_or("") {
                    "eth_chainId" => serde_json::json!("0x1"),
                    "eth_blockNumber" => serde_json::json!("0x200"),
                    // The block-tag probe: today's number, whatever was asked.
                    "eth_call" if req["params"][0]["to"].is_null() => {
                        serde_json::json!(format!("0x{:064x}", 0x200))
                    }
                    _ => {
                        return axum::Json(serde_json::json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32000,"message":"not served"}}));
                    }
                };
                axum::Json(serde_json::json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        // The port may have served an earlier stand-in; its pace must not carry over.
        crate::chain::pacing::forget(&url);
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        s.rpc_urls.insert(
            cfg.chain.clone(),
            crate::settings::Endpoints::from(url.as_str()),
        );
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let (_, aave) = ctx_with_aave_library().await;
        ctx.libraries = aave.libraries.clone();
        let (mgmt, acct) = {
            let lib = ctx.lib("demo").unwrap();
            (
                rooted_ix(lib.get("aavev3.withdraw_collateral.USDC").unwrap()),
                rooted_ix(lib.get("aavev3.account.USDC").unwrap()),
            )
        };
        let position_id = acct.positionId.to_string();
        let calldata = IMakinaXModule::managePositionCall { mgmt, acct }.abi_encode();
        let inputs = ManageInputs {
            position_id,
            value_new: "1000".into(),
            tx_hash: Some(format!("0x{}", "ab".repeat(32))),
            tx_block: Some(500),
            calldata: format!("0x{}", alloy::primitives::hex::encode(&calldata)),
            operator: format!("{:#x}", alloy::primitives::Address::repeat_byte(7)),
        };
        let why = measure_manage(&ctx, &cfg, &inputs, Some(U256::from(1000)), None)
            .await
            .expect_err("never measured from today's state");
        // Held, with why (here the node does not serve the transaction).
        assert!(
            why.reason
                .starts_with("no network connection could show the state before"),
            "{}",
            why.reason
        );
        assert!(!why.owner_reset_only && !why.remeasure_only);
        server.abort();
    }

    /// How the mock node behaves (see [`onchain_node`]).
    #[derive(Clone, Copy)]
    struct NodeShape {
        /// The event says the module checked the change on chain.
        checks: bool,
        receipt_ok: bool,
        caps_readable: bool,
        /// The block-1 probe gets a rate limit (unknown).
        probe_limited: bool,
        /// Something else in the receipt.
        extra: Extra,
        /// Both position loss caps, in bps.
        cap_bps: u64,
        /// The number probe answers honestly (the node looks like it
        /// serves past blocks), but its state is today's: the sender's
        /// nonce before its transaction already counts it.
        honest_probe_today_state: bool,
        /// The node really serves past blocks: the position was worth 5000 before.
        serves_past: bool,
    }
    /// What else the receipt shows leaving the Safe.
    #[derive(Clone, Copy, PartialEq)]
    enum Extra {
        None,
        /// 500 of a token the instruction does not declare (priced 1:1).
        Undeclared,
        /// An NFT (a Transfer with no amount) the call does not declare.
        Nft,
        /// A claim ticket of a contract the call calls, burned; `paid`: that contract also pays the
        /// Safe in the same transaction.
        Ticket {
            paid: bool,
        },
    }
    /// A contract the Aave supply instruction calls (its pool), so a ticket of its own counts.
    const ISSUER: alloy::primitives::Address =
        alloy::primitives::address!("87870bca3f3fd6335c3f4ce8392d69350b4fa4e2");
    const OTHER: alloy::primitives::Address = alloy::primitives::Address::repeat_byte(0x44);
    const CLEAN: NodeShape = NodeShape {
        checks: true,
        receipt_ok: true,
        caps_readable: true,
        probe_limited: false,
        extra: Extra::None,
        cap_bps: 100,
        honest_probe_today_state: false,
        serves_past: false,
    };

    /// A node that ignores block tags (HyperEVM's) unless its shape says otherwise, serving one Aave USDC
    /// deposit Orbit sent: the transaction, its receipt with the module's
    /// PositionManaged event, and the module's loss caps.
    async fn onchain_node(
        cfg: &crate::settings::MachineConfig,
        ctx: &super::super::PipelineCtx,
        shape: NodeShape,
    ) -> (
        String,
        tokio::task::JoinHandle<()>,
        ExecutionResult,
        crate::writes::SimulationResult,
    ) {
        use alloy::consensus::{SignableTransaction as _, TxEip1559, TxEnvelope};
        use alloy::network::TxSignerSync as _;
        use alloy::primitives::{B256, TxKind};
        use alloy::sol_types::{SolCall as _, SolEvent as _};
        use serde_json::{Value, json};
        let lib = ctx.lib("demo").unwrap();
        let mgmt = rooted_ix(lib.get("aavev3.add_collateral.USDC").unwrap());
        let acct = rooted_ix(lib.get("aavev3.account.USDC").unwrap());
        let position = acct.positionId;
        let calldata = IMakinaXModule::managePositionCall { mgmt, acct }.abi_encode();
        let signer = alloy::signers::local::PrivateKeySigner::random();
        let operator = signer.address();
        let module = cfg.module;
        let mut tx = TxEip1559 {
            chain_id: 1,
            nonce: 0,
            gas_limit: 1_000_000,
            max_fee_per_gas: 1,
            max_priority_fee_per_gas: 1,
            to: TxKind::Call(module),
            value: U256::ZERO,
            access_list: Default::default(),
            input: calldata.clone().into(),
        };
        let sig = signer.sign_transaction_sync(&mut tx).unwrap();
        let envelope: TxEnvelope = tx.into_signed(sig).into();
        let hash = *envelope.tx_hash();
        let rpc_tx = serde_json::to_value(alloy::rpc::types::Transaction {
            inner: alloy::consensus::transaction::Recovered::new_unchecked(envelope, operator),
            block_hash: Some(B256::repeat_byte(9)),
            block_number: Some(500),
            transaction_index: Some(0),
            effective_gas_price: Some(1),
        })
        .unwrap();
        let flag = |b: bool| format!("0x{:064x}", u8::from(b));
        let safe = cfg.safe;
        let usdc: alloy::primitives::Address = "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"
            .parse()
            .unwrap();
        let a_usdc: alloy::primitives::Address = "0x98c23e9d8f34fefb1b7bd6a91b7ff122f4e16f5c"
            .parse()
            .unwrap();
        let topic = |a: alloy::primitives::Address| format!("{:#x}", a.into_word());
        let transfer = |token: alloy::primitives::Address,
                        from: alloy::primitives::Address,
                        to: alloy::primitives::Address,
                        data: String,
                        extra_topic: Option<String>| {
            let mut topics = vec![
                format!(
                    "{:#x}",
                    crate::chain::module::IERC20::Transfer::SIGNATURE_HASH
                ),
                topic(from),
                topic(to),
            ];
            topics.extend(extra_topic);
            json!({
                "address": format!("{token:#x}"),
                "topics": topics,
                "data": data,
                "blockNumber": "0x1f4",
                "blockHash": format!("{:#x}", B256::repeat_byte(9)),
                "transactionHash": format!("{hash:#x}"),
                "transactionIndex": "0x0",
                "logIndex": "0x1",
                "removed": false,
            })
        };
        let logs_with = |shape: NodeShape, event: Value| {
            let mut logs = vec![
                event,
                transfer(usdc, safe, POOL, format!("0x{:064x}", 1_000), None),
                transfer(
                    a_usdc,
                    alloy::primitives::Address::ZERO,
                    safe,
                    format!("0x{:064x}", 1_000),
                    None,
                ),
            ];
            match shape.extra {
                Extra::None => {}
                Extra::Undeclared => {
                    logs.push(transfer(OTHER, safe, POOL, format!("0x{:064x}", 500), None))
                }
                Extra::Nft => logs.push(transfer(
                    OTHER,
                    safe,
                    POOL,
                    "0x".into(),
                    Some(format!("0x{:064x}", 9)),
                )),
                Extra::Ticket { paid } => {
                    logs.push(transfer(
                        ISSUER,
                        safe,
                        alloy::primitives::Address::ZERO,
                        "0x".into(),
                        Some(format!("0x{:064x}", 9)),
                    ));
                    if paid {
                        logs.push(transfer(
                            OTHER,
                            ISSUER,
                            safe,
                            format!("0x{:064x}", 1_009),
                            None,
                        ));
                    }
                }
            }
            json!(logs)
        };
        let receipt = json!({
            "transactionHash": format!("{hash:#x}"),
            "transactionIndex": "0x0",
            "blockHash": format!("{:#x}", B256::repeat_byte(9)),
            "blockNumber": "0x1f4",
            "from": format!("{operator:#x}"),
            "to": format!("{module:#x}"),
            "cumulativeGasUsed": "0x5208",
            "gasUsed": "0x5208",
            "effectiveGasPrice": "0x1",
            "contractAddress": null,
            "logs": logs_with(shape, json!({
                "address": format!("{module:#x}"),
                "topics": [
                    format!("{:#x}", IMakinaXModule::PositionManaged::SIGNATURE_HASH),
                    flag(true),
                    flag(shape.checks),
                    format!("0x{:064x}", position),
                ],
                "data": format!("0x{:064x}", 6_000),
                "blockNumber": "0x1f4",
                "blockHash": format!("{:#x}", B256::repeat_byte(9)),
                "transactionHash": format!("{hash:#x}"),
                "transactionIndex": "0x0",
                "logIndex": "0x0",
                "removed": false,
            })),
            "logsBloom": format!("0x{}", "00".repeat(256)),
            "type": "0x2",
            "status": if shape.receipt_ok { "0x1" } else { "0x0" },
        });
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
                let (rpc_tx, receipt) = (rpc_tx.clone(), receipt.clone());
                async move {
                    let fail = |message: &str| {
                        axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32000,"message":message}}))
                    };
                    let tag = req["params"][1].as_str().unwrap_or("latest");
                    let result = match req["method"].as_str().unwrap_or("") {
                        "eth_chainId" => json!("0x1"),
                        "eth_blockNumber" => json!("0x200"),
                        // The block-tag probe (init code, no `to`): today's
                        // number whatever was asked, or a rate limit.
                        "eth_call" if req["params"][0]["to"].is_null() => {
                            if shape.probe_limited {
                                return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32005,"message":"project rate limit"}}));
                            }
                            if shape.honest_probe_today_state || shape.serves_past {
                                let asked = u64::from_str_radix(tag.trim_start_matches("0x"), 16).unwrap();
                                json!(format!("0x{asked:064x}"))
                            } else {
                                json!(format!("0x{:064x}", 0x200))
                            }
                        }
                        // Today's count: the transaction (nonce 0) is in it.
                        "eth_getTransactionCount" => {
                            json!(if shape.serves_past && tag == "0x1f3" { "0x0" } else { "0x1" })
                        }
                        "eth_getLogs" if shape.serves_past => json!([]),
                        "eth_getBalance" if shape.serves_past => json!("0x1"),
                        "eth_getTransactionByHash" => rpc_tx,
                        "eth_getTransactionReceipt" => receipt,
                        "eth_call" => {
                            let input = req["params"][0]["input"]
                                .as_str()
                                .or_else(|| req["params"][0]["data"].as_str())
                                .unwrap();
                            let input: alloy::primitives::Bytes = input.parse().unwrap();
                            let is = |sig: &str| input[..4] == alloy::primitives::keccak256(sig)[..4];
                            if shape.caps_readable
                                && (is("maxPositionIncreaseLossBps()") || is("maxPositionDecreaseLossBps()"))
                            {
                                json!(format!("0x{:064x}", shape.cap_bps))
                            } else if is("accountingCurrency()") {
                                json!(format!("0x{:064x}", U256::from_be_slice(usdc.as_slice())))
                            } else if is("getPrice(address,address)") || is("getReferencePrice(address)") {
                                json!(format!("0x{:064x}", 1_000_000u64))
                            } else if is("decimals()") {
                                json!(format!("0x{:064x}", 6))
                            } else if shape.serves_past && is("balanceOf(address)") {
                                // The payout of a ticket shows in the balance after the block.
                                let paid = matches!(shape.extra, Extra::Ticket { paid: true })
                                    && tag != "0x1f3"
                                    && req["params"][0]["to"]
                                        .as_str()
                                        .is_some_and(|to| to.eq_ignore_ascii_case(&format!("{OTHER:#x}")));
                                json!(format!("0x{:064x}", 7 + 1_009 * u64::from(paid)))
                            } else if shape.serves_past
                                && tag == "0x1f3"
                                && input[..4] == IMakinaXModule::accountForPositionCall::SELECTOR
                            {
                                json!(format!("0x{:064x}", 5_000))
                            } else {
                                return fail("not served by this node");
                            }
                        }
                        _ => return fail("not served by this node"),
                    };
                    axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        // The port may have served an earlier stand-in; its pace must not carry over.
        crate::chain::pacing::forget(&url);
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let mut result = manage_result(true, &position.to_string());
        result.idempotency_key = format!("idem-{hash:#x}");
        result.tx_hash = Some(format!("{hash:#x}"));
        result.block = Some(500);
        result.decoded_events[0]["value"] = json!("6000");
        result.decoded_events[0]["with_accounting_checks"] = json!(shape.checks);
        let mut sim = sim_at(100, 120, "0", "0");
        sim.call.data = format!("0x{}", alloy::primitives::hex::encode(&calldata));
        sim.call.from = format!("{operator:#x}");
        (url, server, result, sim)
    }

    /// A ctx whose chain RPC is `url`, with the Aave library.
    async fn ctx_on(url: &str) -> (crate::settings::MachineConfig, super::super::PipelineCtx) {
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        s.rpc_urls
            .insert(cfg.chain.clone(), crate::settings::Endpoints::from(url));
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let (_, aave) = ctx_with_aave_library().await;
        ctx.libraries = aave.libraries.clone();
        (cfg, ctx)
    }

    /// On an RPC whose past-block reads cannot be trusted (it ignores block
    /// tags, or is not known to serve them), Orbit's own
    /// deposit the module checked on chain is recorded as checked on chain:
    /// no hold, no strike. Without the module's check, a readable cap or a
    /// successful receipt, it is the hold; a reverted action records nothing.
    #[tokio::test]
    async fn a_deposit_the_module_checked_on_chain_needs_no_hold_on_a_tagless_rpc() {
        let (cfg0, ctx0) = ctx_with_aave_library().await;
        for (shape, want) in [
            (CLEAN, "checked_on_chain"),
            (
                NodeShape {
                    probe_limited: true,
                    ..CLEAN
                },
                "unmeasured",
            ),
            (
                NodeShape {
                    checks: false,
                    ..CLEAN
                },
                "unmeasured",
            ),
            (
                NodeShape {
                    caps_readable: false,
                    ..CLEAN
                },
                "unmeasured",
            ),
            (
                NodeShape {
                    receipt_ok: false,
                    ..CLEAN
                },
                "unmeasured",
            ),
            // A node whose header honours the block tag but whose state
            // is today's is caught by the state witness: the not-served
            // path, never a number from today's state.
            (
                NodeShape {
                    honest_probe_today_state: true,
                    ..CLEAN
                },
                "checked_on_chain",
            ),
            // A limit of 100% does not limit losses: the hold.
            (
                NodeShape {
                    cap_bps: 10_000,
                    ..CLEAN
                },
                "unmeasured",
            ),
            // An NFT leaving the Safe outside the module's check fails
            // closed, as on the exact path.
            (
                NodeShape {
                    extra: Extra::Nft,
                    ..CLEAN
                },
                "unmeasured",
            ),
        ] {
            let (url, server, result, sim) = onchain_node(&cfg0, &ctx0, shape).await;
            let (cfg, ctx) = ctx_on(&url).await;
            record_observation(&ctx, "demo", &cfg, &result, &sim).await;
            let obs = recorded(&ctx);
            assert_eq!(obs.len(), 1, "{want}: {obs:?}");
            assert_eq!(obs[0].kind, want, "{obs:?}");
            assert_eq!(obs[0].realized_loss_raw, "0");
            let detail: serde_json::Value = serde_json::from_str(&obs[0].detail_json).unwrap();
            if want == "checked_on_chain" {
                assert_eq!(detail["note"], CHECKED_ON_CHAIN_NOTE);
                // Bounded by the module's limit, never a measured 0.
                assert_eq!(detail["loss"], "bounded by your module's limit of 1%");
            }
            if shape.cap_bps >= 10_000 {
                assert!(
                    detail["reason"].as_str().unwrap().contains("100% or more"),
                    "{detail}"
                );
            }
            server.abort();
        } // 500 of an undeclared token leaving the Safe is counted (the
        // module never saw it), in full toward a pause.
        let (url, server, result, sim) = onchain_node(
            &cfg0,
            &ctx0,
            NodeShape {
                extra: Extra::Undeclared,
                ..CLEAN
            },
        )
        .await;
        let (cfg, ctx) = ctx_on(&url).await;
        record_observation(&ctx, "demo", &cfg, &result, &sim).await;
        let obs = recorded(&ctx);
        assert_eq!(obs[0].kind, "checked_on_chain");
        assert_eq!(obs[0].realized_loss_raw, "500");
        assert_eq!(
            obs[0].max_allowed_loss_raw, "500",
            "bleeding: counts toward a pause"
        );
        server.abort();
        // A reverted action is never recorded.
        let (url, server, mut result, sim) = onchain_node(&cfg0, &ctx0, CLEAN).await;
        let (cfg, ctx) = ctx_on(&url).await;
        result.status = "reverted".into();
        record_observation(&ctx, "demo", &cfg, &result, &sim).await;
        assert!(recorded(&ctx).is_empty());
        server.abort();
    }

    /// Collecting a matured withdrawal burns its ticket. A hold on such a position is measured again
    /// before the next check and goes, with no owner reset and no loss counted: by the module's own
    /// check, or from past blocks where the connection serves them. A ticket burned without a payout
    /// stays held.
    #[tokio::test]
    async fn a_hold_for_a_collected_withdrawal_lifts_by_itself() {
        let (cfg0, ctx0) = ctx_with_aave_library().await;
        for (paid, serves_past) in [(true, false), (true, true), (false, false), (false, true)] {
            let shape = NodeShape {
                extra: Extra::Ticket { paid },
                serves_past,
                ..CLEAN
            };
            let (url, server, result, sim) = onchain_node(&cfg0, &ctx0, shape).await;
            let (cfg, ctx) = ctx_on(&url).await;
            // The row of a hold without a measured value.
            let inputs = ManageInputs {
                position_id: AAVE_USDC.into(),
                value_new: "6000".into(),
                tx_hash: result.tx_hash.clone(),
                tx_block: result.block,
                calldata: sim.call.data.clone(),
                operator: sim.call.from.clone(),
            };
            let why = Unmeasurable::uncounted_drop("a token left the Safe without an amount");
            let row = BleedObsRow {
                machine: "demo".into(),
                ts_unix: 100,
                ref_id: "collected".into(),
                kind: UNMEASURED.into(),
                realized_loss_raw: "0".into(),
                max_allowed_loss_raw: "0".into(),
                detail_json: unmeasured_detail(&inputs, &why).to_string(),
            };
            ctx.indexer
                .lock()
                .unwrap()
                .insert_bleed_observation(&row)
                .unwrap();
            let held = || unmeasured_holds(&ctx.indexer, "demo").unwrap();
            assert!(held().len() == 1 && held()[0].remeasure_only);
            remeasure_holds_at(&ctx, "demo", &cfg, 1_000).await;
            let rows = recorded(&ctx);
            assert_eq!(rows.len(), 1, "{rows:?}");
            if paid {
                assert!(held().is_empty(), "{rows:?}");
                assert_eq!(rows[0].kind == CHECKED_ON_CHAIN, !serves_past, "{rows:?}");
                assert_eq!(
                    (rows[0].ts_unix, rows[0].realized_loss_raw.as_str()),
                    (1_000, "0")
                );
                let detail: serde_json::Value = serde_json::from_str(&rows[0].detail_json).unwrap();
                if serves_past {
                    assert_eq!(detail["value_prev"], "5000");
                    assert_eq!(detail["flows_source"], "receipt");
                }
                assert_eq!(
                    (&detail["remeasured"], &detail["tx_ts"]),
                    (&true.into(), &100.into())
                );
            } else {
                assert!(held().len() == 1 && held()[0].remeasure_only, "{rows:?}");
            }
            server.abort();
        }
    }

    async fn ctx_with_aave_library() -> (crate::settings::MachineConfig, super::super::PipelineCtx)
    {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let lib =
            crate::instructions::InstructionLibrary::load(&crate::settings::RootfileSource::Local(
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/mainnet-aave-20260708.toml"
                )
                .into(),
            ))
            .await
            .unwrap();
        ctx.libraries = std::sync::Arc::new([("demo".to_string(), lib)].into_iter().collect());
        (cfg, ctx)
    }

    fn manage_result(valued: bool, position_id: &str) -> ExecutionResult {
        ExecutionResult {
            timings: None,
            gas: None,
            idempotency_key: "idem-r3".into(),
            duplicate: false,
            status: "success".into(),
            tx_hash: Some(format!("0x{}", "ab".repeat(32))),
            gas_used: Some(100_000),
            block: Some(500),
            decoded_events: vec![serde_json::json!({
                "event": "PositionManaged",
                "with_valuation": valued,
                "with_accounting_checks": valued,
                "position_id": position_id,
                "value": "1000000",
            })],
            error: None,
            notes: None,
            core_order: None,
            core_transfer: None,
        }
    }

    fn recorded(ctx: &super::super::PipelineCtx) -> Vec<BleedObsRow> {
        ctx.indexer
            .lock()
            .unwrap()
            .bleed_observations_since("demo", 0)
            .unwrap()
    }

    /// A valued deposit or withdrawal whose loss cannot be
    /// measured (no pre-transaction read, no still-valid simulation) is
    /// recorded as UNMEASURED — never silently skipped.
    #[tokio::test]
    async fn a_manage_that_cannot_be_measured_is_recorded_unmeasured() {
        let (cfg, ctx) = ctx_with_aave_library().await;
        // The simulation's receipt expired long before block 500.
        let sim = sim_at(100, 120, "1000000", "1000000");
        record_observation(&ctx, "demo", &cfg, &manage_result(true, AAVE_USDC), &sim).await;
        let obs = recorded(&ctx);
        assert_eq!(obs.len(), 1, "{obs:?}");
        assert_eq!(obs[0].kind, "unmeasured");
        let detail: serde_json::Value = serde_json::from_str(&obs[0].detail_json).unwrap();
        assert_eq!(detail["position_id"], AAVE_USDC);
        assert!(detail["reason"].as_str().is_some_and(|r| !r.is_empty()));
        // Retryable: the inputs to measure it again are kept.
        assert_eq!(detail["owner_reset_only"], false);
        assert_eq!(detail["retry"]["tx_block"], 500);
        assert_eq!(detail["retry"]["value_new"], "1000000");
    }

    /// A manage with NO valuation on a position the
    /// library CAN value (Orbit always pairs it, so only a hand-built call
    /// gets here) is unmeasured; a position the package gives no valuation
    /// for has nothing to measure and records nothing.
    #[tokio::test]
    async fn an_unvalued_manage_is_unmeasured_only_where_a_valuation_exists() {
        let (cfg, ctx) = ctx_with_aave_library().await;
        let sim = sim_at(100, 120, "0", "0");
        record_observation(&ctx, "demo", &cfg, &manage_result(false, "424242"), &sim).await;
        assert!(recorded(&ctx).is_empty(), "no valuation exists for 424242");
        record_observation(&ctx, "demo", &cfg, &manage_result(false, AAVE_USDC), &sim).await;
        let obs = recorded(&ctx);
        assert_eq!(obs.len(), 1, "{obs:?}");
        assert_eq!(obs[0].kind, "unmeasured");
        let detail: serde_json::Value = serde_json::from_str(&obs[0].detail_json).unwrap();
        assert_eq!(detail["owner_reset_only"], true, "an integrity hold");
    }

    /// A `managePosition` call that values the Aave USDC position it manages,
    /// encoded the one exact way Orbit builds it.
    fn aave_call() -> Vec<u8> {
        use alloy::sol_types::SolCall as _;
        let ix = |commands: usize| IMakinaXModule::Instruction {
            positionId: AAVE_USDC.parse().unwrap(),
            isDebt: false,
            groupId: U256::ZERO,
            instructionType: 1,
            affectedTokens: vec![alloy::primitives::Address::repeat_byte(0xa0)],
            positionTokens: vec![],
            commands: vec![alloy::primitives::B256::repeat_byte(1); commands],
            state: vec![alloy::primitives::Bytes::new()],
            stateBitmap: 0,
            merkleProof: vec![],
        };
        IMakinaXModule::managePositionCall {
            mgmt: ix(2),
            acct: ix(1),
        }
        .abi_encode()
    }

    /// Only the call's one exact encoding is read. Trailing bytes or
    /// a word with dirty bits decode leniently, but the module and Orbit could
    /// read such data differently, so it is an integrity hold, the same as a
    /// call that values another position.
    #[test]
    fn calldata_that_is_not_in_its_exact_form_is_an_integrity_hold() {
        let exact = aave_call();
        assert!(strictly_encoded(&exact).is_ok());
        // Not a managePosition call at all: decided later.
        assert!(strictly_encoded(&[0u8; 4]).is_ok());

        let mut trailing = exact.clone();
        trailing.extend_from_slice(&[0xde; 32]);
        // Dirty high bits in the first affected token's address word.
        let mut dirty = exact.clone();
        let word = alloy::primitives::Address::repeat_byte(0xa0);
        let at = dirty
            .windows(32)
            .position(|w| w[..12] == [0u8; 12] && w[12..] == word[..])
            .expect("the address word");
        dirty[at] = 0x01;
        for bad in [trailing, dirty] {
            use alloy::sol_types::SolCall as _;
            assert!(
                IMakinaXModule::managePositionCall::abi_decode(&bad).is_ok(),
                "decodes leniently"
            );
            let why = strictly_encoded(&bad).expect_err("held");
            assert!(why.owner_reset_only, "{why:?}");
        }
    }

    /// A retryable unmeasured action on the Aave USDC position at block 10,
    /// lifted by a measured action on it at block 20.
    fn lifted_hold(ctx: &super::super::PipelineCtx, calldata: Vec<u8>) {
        let inputs = ManageInputs {
            position_id: AAVE_USDC.into(),
            value_new: "1000000".into(),
            tx_hash: Some(format!("0x{}", "ab".repeat(32))),
            tx_block: Some(10),
            calldata: alloy::primitives::hex::encode_prefixed(calldata),
            operator: format!("{:#x}", alloy::primitives::Address::repeat_byte(0x0e)),
        };
        let why = Unmeasurable::retryable("the node was down");
        let put = |r: BleedObsRow| {
            ctx.indexer
                .lock()
                .unwrap()
                .insert_bleed_observation(&r)
                .unwrap()
        };
        put(BleedObsRow {
            machine: "demo".into(),
            ts_unix: 100,
            ref_id: "held".into(),
            kind: UNMEASURED.into(),
            realized_loss_raw: "0".into(),
            max_allowed_loss_raw: "0".into(),
            detail_json: unmeasured_detail(&inputs, &why).to_string(),
        });
        put(BleedObsRow {
            machine: "demo".into(),
            ts_unix: 200,
            ref_id: "later".into(),
            kind: "increase".into(),
            realized_loss_raw: "0".into(),
            max_allowed_loss_raw: "10".into(),
            detail_json: serde_json::json!({"position_id": AAVE_USDC, "tx_block": 20}).to_string(),
        });
        assert!(
            unmeasured_holds(&ctx.indexer, "demo").unwrap().is_empty(),
            "lifted"
        );
    }

    fn held_detail(ctx: &super::super::PipelineCtx) -> serde_json::Value {
        let rows = recorded(ctx);
        let row = rows.iter().find(|r| r.ref_id == "held").unwrap();
        serde_json::from_str(&row.detail_json).unwrap()
    }

    /// A hold lifted by a later action is still re-measured, so its
    /// own loss is found and counted, never forgotten. Here the retry finds
    /// the call was not in its exact form: it becomes an owner-reset hold.
    #[tokio::test]
    async fn a_lifted_hold_is_still_measured_again() {
        let (cfg, ctx) = ctx_with_aave_library().await;
        let mut bad = aave_call();
        bad.extend_from_slice(&[0xde; 32]);
        lifted_hold(&ctx, bad);
        remeasure_holds_at(&ctx, "demo", &cfg, 1_000).await;
        let held = unmeasured_holds(&ctx.indexer, "demo").unwrap();
        assert_eq!(held.len(), 1, "{held:?}");
        assert!(held[0].owner_reset_only);
    }

    /// A lifted action is tried again at most once per Orbit's own
    /// poll back-off (the poll interval, doubling after each failed try up to
    /// the poller's cap): no new number, and the RPC is not hammered. An
    /// open hold is still tried before every check.
    #[tokio::test]
    async fn a_lifted_hold_is_retried_at_the_poll_back_off() {
        let (cfg, ctx) = ctx_with_aave_library().await;
        lifted_hold(&ctx, aave_call());
        let interval = ctx.settings.mcp.poll_interval_s as i64;
        remeasure_holds_at(&ctx, "demo", &cfg, 1_000).await;
        let d = held_detail(&ctx);
        assert_eq!(
            (d["retry_tries"].as_u64(), d["retry_last_unix"].as_i64()),
            (Some(1), Some(1_000))
        );
        // Not yet due: untouched.
        remeasure_holds_at(&ctx, "demo", &cfg, 1_000 + interval).await;
        assert_eq!(held_detail(&ctx)["retry_tries"], 1);
        // Due after twice the interval.
        remeasure_holds_at(&ctx, "demo", &cfg, 1_000 + 2 * interval).await;
        assert_eq!(held_detail(&ctx)["retry_tries"], 2);
        assert!(
            unmeasured_holds(&ctx.indexer, "demo").unwrap().is_empty(),
            "still lifted"
        );
        assert_eq!(recorded(&ctx).len(), 2, "nothing else written");
    }

    /// End to end: the hold is recorded, owner-reset-only, before any
    /// chain read; the exact call stays a retryable hold on a dead RPC.
    #[tokio::test]
    async fn a_trailing_garbage_call_is_recorded_as_an_integrity_hold() {
        let (cfg, ctx) = ctx_with_aave_library().await;
        let mut sim = sim_at(100, 120, "1000000", "1000000");
        let mut bad = aave_call();
        bad.extend_from_slice(&[0xde; 32]);
        sim.call.data = alloy::primitives::hex::encode_prefixed(&bad);
        record_observation(&ctx, "demo", &cfg, &manage_result(true, AAVE_USDC), &sim).await;
        let obs = recorded(&ctx);
        assert_eq!(obs.len(), 1, "{obs:?}");
        assert_eq!(obs[0].kind, "unmeasured");
        let detail: serde_json::Value = serde_json::from_str(&obs[0].detail_json).unwrap();
        assert_eq!(detail["owner_reset_only"], true, "{detail}");

        let (cfg, ctx) = ctx_with_aave_library().await;
        sim.call.data = alloy::primitives::hex::encode_prefixed(aave_call());
        record_observation(&ctx, "demo", &cfg, &manage_result(true, AAVE_USDC), &sim).await;
        let detail: serde_json::Value =
            serde_json::from_str(&recorded(&ctx)[0].detail_json).unwrap();
        assert_eq!(detail["owner_reset_only"], false, "{detail}");
    }

    /// What lifts each kind of hold is exactly what the refusal
    /// promises. A retryable hold lifts on a later measured action on the
    /// same position; an owner-reset-only hold does not; an owner reset lifts
    /// both even when nothing tripped. Holds never count toward a trip.
    #[test]
    fn holds_lift_exactly_as_promised() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        let row = |ts: i64, r: &str, kind: &str, pid: &str, strict: bool| BleedObsRow {
            machine: "demo".into(),
            ts_unix: ts,
            ref_id: r.into(),
            kind: kind.into(),
            realized_loss_raw: "0".into(),
            max_allowed_loss_raw: "0".into(),
            // The transaction's block: here, the same number as its time.
            detail_json: serde_json::json!({
                "position_id": pid, "owner_reset_only": strict, "tx_block": ts
            })
            .to_string(),
        };
        let put = |r: BleedObsRow| store.lock().unwrap().insert_bleed_observation(&r).unwrap();
        let held = || unmeasured_holds(&store, "demo").unwrap();
        assert!(!owner_reset(&store, "demo", 1).unwrap(), "nothing to reset");

        put(row(10, "a", "increase", "7", false));
        put(row(20, "b", UNMEASURED, "7", false));
        put(row(21, "c", UNMEASURED, "9", true));
        put(obs_row("demo", 30, "s", 1, 2)); // a swap: irrelevant
        assert_eq!(
            held(),
            vec![
                UnmeasuredHold {
                    position_id: "9".into(),
                    ref_id: "c".into(),
                    owner_reset_only: true,
                    remeasure_only: false,
                },
                UnmeasuredHold {
                    position_id: "7".into(),
                    ref_id: "b".into(),
                    owner_reset_only: false,
                    remeasure_only: false,
                },
            ]
        );
        let s = current_status(&store, "demo", &CircuitBreaker::default(), 60, None, 31).unwrap();
        assert!(!s.state.is_tripped(), "a hold is not a trip");

        // A later measured action lifts the retryable hold only.
        put(row(40, "d", "decrease", "7", false));
        put(row(41, "e", "decrease", "9", false));
        assert_eq!(held().len(), 1);
        assert!(held()[0].owner_reset_only);

        // The owner's reset lifts it with no trip in place.
        assert!(owner_reset(&store, "demo", 50).unwrap());
        assert!(held().is_empty());
    }

    /// Holds are ordered by the transaction's block, not by
    /// when a row was recorded — a late re-measurement of an OLDER action
    /// never lifts a hold on a NEWER one; a later block does.
    #[test]
    fn an_older_action_measured_late_does_not_lift_a_newer_hold() {
        let row = |ts: i64, r: &str, kind: &str, block: u64| BleedObsRow {
            machine: "demo".into(),
            ts_unix: ts,
            ref_id: r.into(),
            kind: kind.into(),
            realized_loss_raw: "0".into(),
            max_allowed_loss_raw: "1".into(),
            detail_json: serde_json::json!({
                "position_id": "7", "tx_block": block, "owner_reset_only": false
            })
            .to_string(),
        };
        // Recorded in time order: the hold (block 20) at t=100, then the
        // re-measurement of an action from block 10 at t=200.
        let rows = vec![
            row(100, "held", UNMEASURED, 20),
            row(200, "older", "increase", 10),
        ];
        let holds = holds_from(&rows);
        assert_eq!(holds.len(), 1, "{holds:?}");
        assert_eq!(holds[0].ref_id, "held");
        let mut later = rows.clone();
        later.push(row(300, "newer", "decrease", 30));
        assert!(
            holds_from(&later).is_empty(),
            "a measured action in a later block lifts it"
        );
    }

    /// `record_observation` never treats a bridge send as a loss. A bridge send
    /// decodes exactly one event, `AcrossDeposit`, never `Swap` or a valued
    /// `PositionManaged`; the in-flight bridged amount is NAV credit. Calls the
    /// producer directly, against a dead-RPC offline `ctx`: a bridge-only event
    /// list takes the early `Ok(())` return with no RPC, so the assertion
    /// exercises the event-kind exclusion itself.
    #[tokio::test]
    async fn record_observation_excludes_bridge_send() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let cfg = s.machines["demo"].clone();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;

        // What a bridge send decodes: only an AcrossDeposit event — no
        // Swap, no PositionManaged.
        let bridge_result = ExecutionResult {
            timings: None,
            gas: None,
            idempotency_key: "idem-bridge-pin".into(),
            duplicate: false,
            status: "success".into(),
            tx_hash: Some("0xdeadbeefpin".into()),
            gas_used: Some(100_000),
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
        let sim = crate::writes::SimulationResult {
            core_writer: None,
            gas_budget: None,
            fork_state: None,
            fork_state_note: None,
            sim_receipt: crate::writes::SimReceipt {
                id: "sim_pin".into(),
                issued_block: 1,
                expires_block: 21,
            },
            success: true,
            operating_mode: "OPEN".into(),
            block: 1,
            backend: "fork".into(),
            gas_estimate: Some(100_000),
            expected: None,
            balance_diffs: vec![],
            error: None,
            backend_override_ignored: None,
            sim_backend_fallback_from: None,
            fidelity_note: None,
            call: crate::writes::simulate::CallEcho {
                from: "0x".into(),
                to: "0x".into(),
                data: "0x".into(),
                value: "0".into(),
            },
            policy: None,
            timings: None,
            ready_to_execute: None,
            next: None,
        };

        record_observation(&ctx, "demo", &cfg, &bridge_result, &sim).await;

        let obs = ctx
            .indexer
            .lock()
            .unwrap()
            .bleed_observations_since("demo", 0)
            .unwrap();
        assert!(
            obs.is_empty(),
            "a bridge send must never produce a bleed observation via record_observation: {obs:?}"
        );
    }

    /// With a pending bridge operation seeded in the operations table (not the
    /// observations table), `current_status` answers untripped even under a
    /// hair-trigger max-window-loss. `current_status` only reads
    /// `bleed_observations_since`; the exclusion itself is pinned at the
    /// producer by `record_observation_excludes_bridge_send`.
    #[test]
    fn in_flight_bridge_never_trips_breaker() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        let params = CircuitBreaker::default();
        let m = "demo";
        let t0 = 1_800_000_000i64;

        // A pending bridge op with a huge notional — but no bleed
        // observation is ever recorded for it.
        let pending = crate::bridges::PendingBridge {
            bridge: "across_v4".into(),
            bridge_id: 1,
            source_chain: "base".into(),
            dest_chain: "arbitrum".into(),
            dest_chain_id: 42161,
            input_token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".into(),
            output_token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".into(),
            input_amount: "1000000000000000000000000".into(), // 1,000,000 tokens
            min_output_amount: "990000000000000000000000".into(),
            output_amount: "995000000000000000000000".into(),
            recipient: "0x1111111111111111111111111111111111111111".into(),
            deposit_id: Some("42".into()),
            source_tx: Some("0xabc".into()),
            sent_block: Some(100),
            sent_unix: t0,
            fill_deadline_unix: Some(t0 + 3600),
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
            claim_tx: None,
            claim_submitted_unix: None,
            attestation_status: None,
            escalation_notified: false,
            forward_state: None,
            cctp_route: None,
            settled_by: None,
        };
        store
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: "op-huge-bridge".into(),
                machine: m.into(),
                kind: "bridge".into(),
                status: "pending".into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: Some("0xabc".into()),
                detail_json: serde_json::to_string(&pending).unwrap(),
                created_unix: t0,
                updated_unix: t0,
            })
            .unwrap();

        // ZERO bleed observations. max_window_loss is tiny — if the bridged
        // amount somehow counted as a loss, this would trip on the spot.
        let s = current_status(&store, m, &params, 60, Some(U256::from(1u64)), t0 + 30).unwrap();
        assert!(
            !s.state.is_tripped(),
            "a bridge send must never enter the observation set"
        );
    }

    /// Cumulative-only trip through the bookkeeping layer.
    #[test]
    fn cumulative_trip_via_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        let params = CircuitBreaker::default();
        let t0 = 1_800_000_000i64;
        for i in 0..6 {
            // 30% of allowance each — no strikes; total 180 ≥ cap 150.
            store
                .lock()
                .unwrap()
                .insert_bleed_observation(&obs_row("demo", t0 + i * 10, &format!("c{i}"), 30, 100))
                .unwrap();
        }
        let s = current_status(
            &store,
            "demo",
            &params,
            60,
            Some(U256::from(150u64)),
            t0 + 100,
        )
        .unwrap();
        match &s.state {
            BleedState::Tripped { evidence } => assert_eq!(evidence.trigger, "cumulative"),
            other => panic!("expected cumulative trip, got {other:?}"),
        }
    }

    /// A debt repay through the breaker's own bookkeeping: a debt
    /// repay of 1.448771 (debt 14.377212 → 12.928442, 18-dp units) at NAV
    /// 53 with a 100 bps cumulative cap (0.53). Counted as the debt it is,
    /// it is about nothing and nothing trips; booked as an asset (today's
    /// formula, also what an unknown flag gets) it tripped the breaker.
    #[tokio::test]
    async fn a_debt_repay_does_not_trip_the_breaker() {
        let e12 = U256::from(10u64).pow(U256::from(12u64));
        let prev = U256::from(14_377_212u64) * e12;
        let new = U256::from(12_928_442u64) * e12;
        let paid: u64 = 1_448_771;
        // The repay's one flow: USDC out of the Safe (priced 1:1, scaled).
        let logs = [transfer_log(AFF, SAFE, POOL, paid)];
        let use_inflow = crate::chain::position_value::manage_uses_inflow(prev, new, true);
        let (_, counted) =
            count_safe_flows(&logs, SAFE, &[AFF], &[], &[], priced(&[], &[]), use_inflow)
                .await
                .expect("counted");
        let outflow = counted.outflow * e12;
        assert_eq!(outflow, U256::from(paid) * e12);
        let bps = U256::from(100u64);
        let cap = U256::from(53u64) * U256::from(10u64).pow(U256::from(16u64)); // 0.53

        let status = |is_debt: bool| {
            let (loss, allowed, kind) = manage_loss_counting(
                prev,
                new,
                outflow,
                counted.inflow,
                U256::ZERO,
                bps,
                bps,
                is_debt,
            );
            let dir = tempfile::tempdir().unwrap();
            let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
            store
                .lock()
                .unwrap()
                .insert_bleed_observation(&BleedObsRow {
                    machine: "demo".into(),
                    ts_unix: 1_800_000_000,
                    ref_id: "repay".into(),
                    kind: kind.into(),
                    realized_loss_raw: loss.to_string(),
                    max_allowed_loss_raw: allowed.to_string(),
                    detail_json: "{}".into(),
                })
                .unwrap();
            let s = current_status(
                &store,
                "demo",
                &CircuitBreaker::default(),
                60,
                Some(cap),
                1_800_000_030,
            )
            .unwrap();
            // A trip row is stored (and BreakerTripped evented) only on a trip.
            let trips = usize::from(s.trip.is_some());
            (loss, s.state.is_tripped(), trips)
        };
        let (loss, tripped, events) = status(true);
        assert_eq!(loss, e12, "the 0.000001 rounding only");
        assert!(!tripped && events == 0, "a repay never trips the breaker");
        let (old, tripped, events) = status(false);
        assert_eq!(old, U256::from(2_897_541u64) * e12);
        assert!(tripped && events == 1, "the defect, as reported");
    }

    /// A borrow prices what came in and nets to about zero; received
    /// short, the gap is loss; a repay the debt does not fall by is loss.
    #[tokio::test]
    async fn a_debt_borrow_nets_to_zero_and_a_short_repay_is_loss() {
        let (prev, new) = (U256::from(1_000u64), U256::from(1_500u64));
        let use_inflow = crate::chain::position_value::manage_uses_inflow(prev, new, true);
        assert!(
            use_inflow,
            "a borrow sets what came in against the new debt"
        );
        let logs = [transfer_log(AFF, POOL, SAFE, 500)];
        let (_, counted) =
            count_safe_flows(&logs, SAFE, &[AFF], &[], &[], priced(&[], &[]), use_inflow)
                .await
                .expect("counted");
        assert_eq!(counted.inflow, U256::from(500u64));
        let bps = U256::from(50u64);
        let (loss, _, kind) = manage_loss_counting(
            prev,
            new,
            counted.outflow,
            counted.inflow,
            U256::ZERO,
            bps,
            bps,
            true,
        );
        assert_eq!((loss, kind), (U256::ZERO, "increase"));
        let (short, ..) = manage_loss_counting(
            prev,
            new + U256::from(3u64),
            U256::ZERO,
            counted.inflow,
            U256::ZERO,
            bps,
            bps,
            true,
        );
        assert_eq!(short, U256::from(3u64));
        // Paid 100, the debt fell by 40: 60 lost, plus any unexplained drop.
        let (loss, ..) = manage_loss_counting(
            prev,
            prev - U256::from(40u64),
            U256::from(100u64),
            U256::ZERO,
            U256::from(5u64),
            bps,
            bps,
            true,
        );
        assert_eq!(loss, U256::from(65u64));
    }

    /// A call flagged debt whose
    /// value falls with nothing paid out of the Safe (scenario A, an asset
    /// mislabelled as debt withdrawn to nowhere; scenario B, a repay from
    /// collateral inside the protocol) is a loss of the fall, and it trips
    /// the cumulative cap. The canary repay still does not.
    #[tokio::test]
    async fn a_debt_fall_the_safe_did_not_pay_for_trips() {
        let (prev, new) = (U256::from(1_000u64), U256::from(900u64));
        assert!(crate::chain::position_value::manage_uses_inflow(
            prev, new, true
        ));
        // Only dust left the Safe; nothing came in.
        let logs = [transfer_log(AFF, SAFE, POOL, 1)];
        let (_, counted) = count_safe_flows(&logs, SAFE, &[AFF], &[], &[], priced(&[], &[]), true)
            .await
            .expect("counted");
        let bps = U256::from(50u64);
        let (loss, allowed, kind) = manage_loss_counting(
            prev,
            new,
            counted.outflow,
            counted.inflow,
            U256::ZERO,
            bps,
            bps,
            true,
        );
        assert_eq!((loss, kind), (U256::from(101u64), "decrease"));
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        store
            .lock()
            .unwrap()
            .insert_bleed_observation(&BleedObsRow {
                machine: "demo".into(),
                ts_unix: 1_800_000_000,
                ref_id: "fall".into(),
                kind: kind.into(),
                realized_loss_raw: loss.to_string(),
                max_allowed_loss_raw: allowed.to_string(),
                detail_json: "{}".into(),
            })
            .unwrap();
        let s = current_status(
            &store,
            "demo",
            &CircuitBreaker::default(),
            60,
            Some(U256::from(50u64)),
            1_800_000_030,
        )
        .unwrap();
        assert!(s.state.is_tripped() && s.trip.is_some());
    }
}
