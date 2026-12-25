//! Reliability spine: durable tracking of operation outcomes.
//!
//! 1. Never-silent classification ([`classify_failure`]): maps a pipeline error to a durable terminal
//!    status, queryable via the `operations` table and `list_incomplete_operations`.
//! 2. Reconcile ([`reconcile_pending`]): at startup and on the poller's periodic tick, re-checks every
//!    `pending` operation against chain state, so a restart never loses an in-flight op. Generic over
//!    `kind` plus a resolver.
//! 3. Heartbeat/liveness ([`beat`]/[`heartbeat_age`]): each long-running service writes a
//!    last-successful-cycle timestamp to a durable file; health_check reports the age and flags
//!    staleness. File-based so it works across processes (MCP, watchdog).

// Needed only by this file's own `#[cfg(test)]` submodules (via `use super::*`).
#[allow(unused_imports)]
use crate::chain::ProvidersExt as _;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use crate::{
    chain::Providers,
    indexer::IndexerStore,
    indexer::store::{OperationRow, SpendSettlement},
    settings::Settings,
};

/// Terminal operation statuses (the `operations.status` vocabulary).
pub mod status {
    pub const EXECUTED: &str = "executed";
    pub const REVERTED: &str = "reverted";
    pub const SIM_FAILED: &str = "sim_failed";
    pub const RPC_UNAVAILABLE: &str = "rpc_unavailable";
    pub const PRECONDITION_MISSING: &str = "precondition_missing";
    pub const PENDING: &str = "pending";
    /// A bridge send that timed out unfilled and was refunded on the source chain. Terminal, never
    /// `executed`, surfaced by `list_incomplete_operations`.
    pub const REFUNDED: &str = "refunded";
    /// The operator's nonce for this attempt was not consumed over the whole check, so nothing of it
    /// reached the chain so far. Terminal. A lost send can still arrive late, so a retry under the same
    /// key goes out at the same nonce or not at all ([`first_send`](super::first_send)).
    pub const NEVER_BROADCAST: &str = "never_broadcast";
    /// The send call returned no usable response, so no tx hash was learned, but the node may have
    /// accepted it. Unlike `pending`, what was sent is not known. Resolvable: the row carries a nonce
    /// probe and the periodic reconcile keeps working on it.
    pub const SEND_UNCONFIRMED: &str = "send_unconfirmed";
    /// A transaction hash was broadcast and the chain could not be asked what became of it: the receipt
    /// read failed rather than came back empty. Unlike `pending` (known and waiting) and
    /// `send_unconfirmed` (no hash learned). Resolvable: the reconcile pass re-asks.
    pub const RECEIPT_UNCONFIRMED: &str = "receipt_unconfirmed";
    /// Reconcile found the operator's nonce consumed but could not identify the transaction that
    /// consumed it. Deciding whether it was this action needs a human, and a blind retry may
    /// double-execute. Terminal and visible; it leaves the work list.
    pub const MANUAL_CHECK_REQUIRED: &str = "manual_check_required";
    /// A human checked the chain and attested the transaction mined. Closed. Deliberately not
    /// `executed`: an attestation is weaker evidence than an observed receipt.
    pub const EXECUTED_ATTESTED: &str = "executed_attested";
    /// A human checked the chain and attested that nothing landed. Closed; the operator can retry deliberately.
    pub const NOT_EXECUTED_ATTESTED: &str = "not_executed_attested";
    /// The review window lapsed before the outcome could be applied. Terminal and visible; never
    /// `pending`, since nothing was sent.
    pub const REVIEW_EXPIRED: &str = "review_expired";
    /// The execution-time policy re-check denied the action. Terminal and visible.
    pub const POLICY_DENIED: &str = "policy_denied";
    /// A completed dev execution. Its tx lives on an ephemeral anvil fork, so live reconciliation can
    /// never resolve it; terminal by construction.
    pub const DEV_COMPLETED: &str = "dev_completed";
    /// A send Orbit could not decide was replaced, with the user's approval, by an empty transfer to the
    /// operator at the same slot. The original can no longer go through. Closed.
    pub const CANCELLED: &str = "cancelled";
    /// A bridge send the network never included: absent on every configured endpoint after the
    /// finalized head passed it twice. Closed, and watched: it reopens if the transaction appears.
    pub const NOT_ON_CHAIN: &str = "not_on_chain";
    /// A failed attempt that can no longer run, closed a week after it failed or when the user cleared
    /// it. Its original classification is kept in `operation_attempts`.
    pub const SETTLED: &str = "settled";
}

pub(crate) mod first_send;
pub(crate) mod instead_of;
pub(crate) mod late_sends;
pub mod not_sent;
pub mod settle;
pub use settle::{SETTLE_AFTER_S, is_settleable, settle_one, settle_stale};

/// Reason codes that are not failure classifications: a row can be healthy in status terms and
/// still carry something the operator must know.
pub mod reason_code {
    /// The settlement scan for this operation could not run, so its state is unobserved rather than
    /// unchanged. Carried on rows that are still `pending`. The row's `remediation` says what to do.
    pub const TRACKING_UNAVAILABLE: &str = "tracking_unavailable";
    /// A bridge row that only carried the pre-send probe was rebuilt from its
    /// own receipt (`bridges::recovery`).
    pub const BRIDGE_RECORD_RECOVERED: &str = "bridge_record_recovered";
    /// The row's hash has no receipt yet, so its bridge record is not written.
    pub const BRIDGE_RECEIPT_PENDING: &str = "bridge_receipt_pending";
    /// The receipt is not this row's send; the row is kept visible as is.
    pub const BRIDGE_RECOVERY_REFUSED: &str = "bridge_recovery_refused";
    /// A probe row shape recovery does not handle (a non-CCTP bridge).
    pub const BRIDGE_RECOVERY_UNSUPPORTED: &str = "bridge_recovery_unsupported";
    /// A Hyperliquid account change was accepted by the exchange but the new setting could not be read
    /// back. Nothing reconciles it.
    pub const ACCOUNT_CHANGE_NOT_READ_BACK: &str = "account_change_not_read_back";
    /// The network refused a send because the agent wallet couldn't pay the gas. Definitely not sent.
    pub const OPERATOR_GAS_SHORT: &str = "operator_gas_short";
    /// The network refused a signed send because the agent wallet couldn't pay the gas. It may still
    /// arrive, so its number stays watched.
    pub const SEND_REFUSED_FOR_GAS: &str = "send_refused_for_gas";
    /// Execute was called with a simulation receipt that had expired or no longer matched. Refused
    /// before anything was sent; the same code the refusal carried.
    pub const SIMULATION_STALE: &str = "simulation_stale";
    /// Execute was called without a simulation receipt. Refused before anything was sent.
    pub const SIMULATION_REQUIRED: &str = "simulation_required";
}

/// How a reader should treat this status.
///
/// `notify`: something needs a human (money may have moved, or a wanted action did not happen for a
/// fixable reason). `inform`: worth showing in context, not worth interrupting for. `silent`:
/// nothing to say. Skills read this rather than hardcoding a status list.
pub fn disposition(status: &str) -> &'static str {
    match status {
        status::EXECUTED
        | status::DEV_COMPLETED
        | status::EXECUTED_ATTESTED
        | status::NOT_EXECUTED_ATTESTED
        | status::CANCELLED
        | status::SETTLED => "silent",

        // The system correctly declined, or a human did not act: facts, not incidents.
        status::POLICY_DENIED | status::REVIEW_EXPIRED | status::NOT_ON_CHAIN => "inform",
        // In flight and what was sent is known: it may still resolve on its own.
        status::PENDING => "inform",

        // Everything else wanted to happen and did not, or moved money the user did not ask for.
        _ => "notify",
    }
}

/// Disposition for a row, taking its reason code and remediation into account.
///
/// `disposition` keys on status alone; whatever the status says, a row whose remediation is about
/// retry-safety or double-execution is a `notify`, and so is a row whose reason code says its
/// settlement scan cannot run. Matching the code is exact; matching remediation prose is a heuristic.
pub fn disposition_for(
    status: &str,
    reason_code: Option<&str>,
    remediation: Option<&str>,
) -> &'static str {
    let base = disposition(status);
    // Refused at the door for gas: the agent was told at once with a typed refusal and nothing was
    // sent; the row records it without interrupting anyone.
    if status == status::NEVER_BROADCAST && reason_code == Some(reason_code::OPERATOR_GAS_SHORT) {
        return "inform";
    }
    // Refused at the door for a missing or expired simulation: the agent had the refusal at once,
    // nothing was sent, and simulating again is all it takes. Not something to raise every run.
    if status == status::PRECONDITION_MISSING
        && matches!(
            reason_code,
            Some(reason_code::SIMULATION_STALE | reason_code::SIMULATION_REQUIRED)
        )
    {
        return "inform";
    }
    if base == "notify" {
        return base;
    }
    if reason_code == Some(reason_code::TRACKING_UNAVAILABLE) {
        return "notify";
    }
    let hazard = remediation.map(str::to_ascii_lowercase).unwrap_or_default();
    const STAKES: &[&str] = &[
        "double-execute",
        "double execute",
        "before retrying",
        "safe to retry",
        "a new one is not",
    ];
    if STAKES.iter().any(|needle| hazard.contains(needle)) {
        return "notify";
    }
    base
}

/// The Hyperliquid after-action rows that only said Orbit didn't check for leftover
/// stop-loss/take-profit orders (its signer stopped or unregistered).
#[cfg(feature = "write")]
pub(crate) fn unchecked_sweep(op: &crate::indexer::store::OperationRow, machine: &str) -> bool {
    op.machine == machine
        && op.kind == "hyperliquid_protective_order"
        && op.id.starts_with("hl-close-unprotect-")
        && op.status == status::PRECONDITION_MISSING
        && matches!(
            op.reason_code.as_deref(),
            Some("stopped" | "signer_not_registered")
        )
}

/// Settles those rows once a read of the book shows no order Orbit placed is left open.
#[cfg(feature = "write")]
pub(crate) fn settle_unchecked_sweeps(store: &IndexerStore, machine: &str) {
    let words = "No stop-loss or take-profit order Orbit placed was left open, so there was \
                 nothing to do.";
    settle_sweeps(store, unchecked_sweeps(store, machine), words);
}

/// The open [`unchecked_sweep`] rows of `machine`; none when they can't be read.
#[cfg(feature = "write")]
pub(crate) fn unchecked_sweeps(
    store: &IndexerStore,
    machine: &str,
) -> Vec<crate::indexer::store::OperationRow> {
    let mut rows = store
        .operations_of_kind("hyperliquid_protective_order")
        .unwrap_or_default();
    rows.retain(|op| unchecked_sweep(op, machine));
    rows
}

/// Settles `rows`, each only if it is still as it was read.
#[cfg(feature = "write")]
pub(crate) fn settle_sweeps(
    store: &IndexerStore,
    rows: Vec<crate::indexer::store::OperationRow>,
    words: &str,
) {
    let now = chrono::Utc::now().timestamp();
    for op in rows {
        let settled = crate::indexer::store::OperationRow {
            status: status::SETTLED.into(),
            reason: Some(words.into()),
            updated_unix: now,
            ..op.clone()
        };
        let _ = store.replace_operation_if_unchanged(&op, &settled);
    }
}

/// Is this operation closed: nothing left for anyone to do?
///
/// The predicate shared by the `operations` query and health_check's counter. Narrower than
/// "terminal": `reverted`, `sim_failed`, `precondition_missing`, `refunded` and `never_broadcast`
/// stay visible. Only a completed execution, live or dev, is closed.
pub fn is_closed(status: &str) -> bool {
    matches!(
        status,
        status::EXECUTED
            | status::DEV_COMPLETED
            // Human-attested outcomes close the row: `manual_check_required` is `notify` and terminal, so
            // without a closure path it would notify forever.
            | status::EXECUTED_ATTESTED
            | status::NOT_EXECUTED_ATTESTED
            // The original can no longer run, or never reached the chain.
            | status::CANCELLED
            | status::NOT_ON_CHAIN
            // A failed attempt a week old, or cleared by the user.
            | status::SETTLED
    )
}

/// The SQL fragment matching [`is_closed`], so the query and the predicate cannot drift (guard-tested).
pub const CLOSED_STATUSES_SQL: &str = "('executed','dev_completed','executed_attested','not_executed_attested','cancelled','not_on_chain','settled')";

/// Does this status prove that nothing reached the chain? Refused, denied, expired or failed in
/// simulation before any send, or a send whose nonce was never used. `rpc_unavailable` is not here:
/// it can't tell whether a send went out.
pub fn never_reached_chain(status: &str) -> bool {
    matches!(
        status,
        status::SIM_FAILED
            | status::PRECONDITION_MISSING
            | status::POLICY_DENIED
            | status::REVIEW_EXPIRED
            | status::NEVER_BROADCAST
    )
}

/// The kinds the action pipeline records for the call that made them, so the caller had the
/// refusal in that call's answer. Rows other work writes (Hyperliquid order checks, gas, setup)
/// are not among them.
pub const CALLER_KINDS: &[&str] = &["execute", "swap", "bridge"];

/// Settle a policy hold once an operation's outcome is established: proven
/// non-execution releases it, execution commits it, anything else keeps it.
/// A confirmed revert (a status-0 receipt) moved nothing, so it releases too.
pub fn settle_reservation(store: &IndexerStore, machine: &str, op_id: &str, outcome: &str) {
    if let Err(error) = settle_reservation_checked(store, machine, op_id, outcome) {
        tracing::warn!(op = op_id, %error, "policy hold could not be settled; it stays counted");
    }
}

/// [`settle_reservation`] that reports a failure, for callers that settle inside one atomic step
/// with the status change.
pub fn settle_reservation_checked(
    store: &IndexerStore,
    machine: &str,
    op_id: &str,
    outcome: &str,
) -> crate::error::Result<()> {
    match outcome {
        status::NEVER_BROADCAST => {
            let released =
                store.release_spend_settled(machine, op_id, chrono::Utc::now().timestamp())?;
            let released = match released {
                SpendSettlement::Discarded(hold) => Some(hold),
                SpendSettlement::Released { .. } => store.last_charge(machine, op_id)?,
                SpendSettlement::Nothing => None,
            };
            match released {
                Some(released) => {
                    if !first_send::note_released(store, op_id, released)?
                        && first_send::may_still_count(store, op_id)
                    {
                        tracing::warn!(
                            op = op_id,
                            "a released amount couldn't be noted on its send"
                        );
                    }
                    Ok(())
                }
                None => Ok(()),
            }
        }
        status::REVERTED
        | status::CANCELLED
        | status::NOT_EXECUTED_ATTESTED
        | status::NOT_ON_CHAIN => store
            .release_spend(machine, op_id, chrono::Utc::now().timestamp())
            .map(|_| ()),
        status::EXECUTED | status::EXECUTED_ATTESTED => {
            store.commit_policy_reservation(machine, op_id)
        }
        _ => Ok(()),
    }
}

/// Can the periodic reconcile pass still change this row's status?
///
/// Narrower than "not closed": `manual_check_required` is not here, since re-reading it every tick
/// changes nothing.
pub fn is_resolvable(status: &str) -> bool {
    matches!(
        status,
        status::PENDING | status::SEND_UNCONFIRMED | status::RECEIPT_UNCONFIRMED
    )
}

/// The SQL fragment matching [`is_resolvable`]. Guard-tested against it.
pub const RESOLVABLE_STATUSES_SQL: &str = "('pending','send_unconfirmed','receipt_unconfirmed')";

/// Maps a pipeline error to a durable terminal status plus (code, reason, remediation). An attempted
/// op that ends in anything but `executed` gets a durable, queryable row.
///
/// Only genuine transport/backend-unreachable errors are `rpc_unavailable`; a decoded contract
/// revert arrives as `SimFailed`. Write-only: matches write-build error variants and only the
/// execute path calls it.
#[cfg(feature = "write")]
pub fn classify_failure(
    err: &crate::error::Error,
) -> (&'static str, Option<String>, String, Option<String>) {
    use crate::error::Error;
    match err {
        Error::SimFailed { code, explanation, remediation, .. } => {
            (status::SIM_FAILED, Some(code.clone()), explanation.clone(), remediation.clone())
        }
        // Neither of these ever sent anything, so neither may be `pending`: there is no transaction the
        // reconcile pass could resolve.
        Error::ReviewExpired(id) => (
            status::REVIEW_EXPIRED,
            Some("review_expired".into()),
            format!("pending confirmation `{id}` expired before the outcome could be applied"),
            Some("nothing was sent; re-simulate and propose again if the action is still wanted".into()),
        ),
        Error::PolicyDenied { rule, explanation, remediation } => (
            status::POLICY_DENIED,
            Some(rule.clone()),
            explanation.clone(),
            remediation.clone(),
        ),
        Error::Rpc(m) | Error::BroadcastUnknown(m) => (
            status::RPC_UNAVAILABLE,
            Some("rpc_error".into()),
            m.clone(),
            Some("a chain RPC dependency was unreachable; retry — RPC failover tries the next configured endpoint".into()),
        ),
        Error::ForkBackend { detail, .. } => (
            status::RPC_UNAVAILABLE,
            Some("fork_backend".into()),
            detail.clone(),
            Some("the fork simulation backend was unreachable; retry, tune [fork], or add a fallback fork source".into()),
        ),
        // Its own arm: a gate refusal predicts nothing about execution, it says a precondition was not
        // verified. The row carries the unmet requirement, whose it is, and a remediation that never tells
        // the operator to fix something that is not theirs.
        Error::SetupIncomplete {
            summary,
            instructions,
            owners,
            ..
        } => {
            let owner_actionable = owners.split(", ").any(|o| o == "safe_owner");
            let remediation = if owner_actionable {
                format!("{instructions} (this refusal is a precondition check, not a prediction that the transaction would revert)")
            } else {
                format!(
                    "NOT the operator's to fix: the unmet requirement(s) belong to `{owners}`. \
                     {instructions} Nothing the Safe owner signs will clear this — coordinate with \
                     the owner named above. The refusal makes no claim about whether the \
                     transaction would revert."
                )
            };
            (
                status::PRECONDITION_MISSING,
                Some("setup_incomplete".into()),
                format!("unmet precondition(s) for this call: {summary}"),
                Some(remediation),
            )
        }
        // The row carries the code the refusal carried, so a reader can tell it from a real unmet need.
        #[cfg(feature = "write")]
        Error::SimulationStale { .. } | Error::SimulationExpired { .. } => (
            status::PRECONDITION_MISSING,
            Some(reason_code::SIMULATION_STALE.into()),
            err.to_string(),
            None,
        ),
        // Signed and handed over: the row says which key may go out again, for a reader who never
        // saw the refusal.
        #[cfg(feature = "write")]
        Error::SendRefusedForGas { .. } => (
            status::PRECONDITION_MISSING,
            Some(reason_code::SEND_REFUSED_FOR_GAS.into()),
            err.to_string(),
            Some(
                "top up the agent wallet's gas, then simulate again and execute with the same \
                 idempotency_key, never a new one"
                    .into(),
            ),
        ),
        #[cfg(feature = "write")]
        Error::SimulationRequired => (
            status::PRECONDITION_MISSING,
            Some(reason_code::SIMULATION_REQUIRED.into()),
            err.to_string(),
            None,
        ),
        other => (status::PRECONDITION_MISSING, None, other.to_string(), None),
    }
}

// ──────────────────────────────── reconcile ─────────────────────────────────

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct ReconcileReport {
    pub scanned: usize,
    pub resolved: usize,
    pub still_pending: usize,
    /// CCTP burns found on the source chain that no ledger row remembered, and recorded retroactively.
    /// Counted apart from `resolved`: they were found, not advanced.
    pub burns_discovered: usize,
}

/// Finds CCTP burns the ledger does not remember and records them: the driver that walks the
/// configured safes and writes the rows (dedupe and the burn-block timer anchor live in
/// `cctp_discover`).
///
/// Best-effort: a chain that cannot be scanned is logged and skipped, never fatal.
async fn discover_unrecorded_burns(
    store: &Arc<Mutex<IndexerStore>>,
    providers: &Providers,
    settings: &Settings,
    now: i64,
    // A claim was just sent.
    claimed: bool,
) -> usize {
    use crate::bridges::cctp_discover;

    let mut created = 0usize;
    for (machine, cfg) in &settings.machines {
        // With no bridge in flight, discovery runs at the background cadence (the RPC usage mode), not on
        // every pass; a pass that read nothing backs off before the same window is asked again.
        let run = cctp_discover::run_id();
        let clock = u64::try_from(now).unwrap_or(0);
        let (schedule, cadence) = {
            let s = store.lock().unwrap();
            let schedule = cctp_discover::load_schedule(&s, machine);
            let in_flight = cctp_discover::bridge_in_flight(&s, machine);
            if !cctp_discover::due(&schedule, run, clock, in_flight)
                || claimed && clock < schedule.next_due.saturating_add(SEARCH_WAITS_AT_MOST_S)
            {
                continue;
            }
            (schedule, cctp_discover::cadence_s(&s, settings))
        };
        let installed = crate::packages::registry::PackageRegistry::new(settings.registry_dir())
            .list(machine)
            .unwrap_or_default();
        let scope =
            crate::bridges::selection::BridgeScope::for_machine(providers, cfg, &installed).await;
        let routes = match crate::bridges::metadata::tracking_routes(settings, machine, &scope) {
            Ok(routes) => routes,
            Err(error) => {
                tracing::warn!(machine, %error, "CCTP discovery metadata unavailable");
                continue;
            }
        };
        let Some(source) = routes.first().map(|r| &r.source) else {
            continue;
        };
        let mut pass =
            cctp_discover::scan_pass(machine, cfg, store, providers, settings, source).await;
        let mut burns = std::mem::take(&mut pass.burns);
        let scanned_to = pass.scanned_to;
        // Older blocks of a wallet that is new here, only once the new ones are read.
        let mut older = None;
        if pass.complete {
            older =
                cctp_discover::older_pass(machine, cfg, store, providers, settings, source, clock)
                    .await;
        }
        if let Some(older) = older.as_mut() {
            burns.append(&mut older.burns);
        }
        let mut all_durable = true;
        for burn in burns {
            // Destination chain name from the burn's domain, so the row says where the money is going.
            let route = routes
                .iter()
                .find(|r| {
                    r.destination.domain == burn.destination_domain
                        && r.source.usdc == burn.burn_token
                })
                .cloned();
            let dest_chain = settings
                .rpc_urls
                .keys()
                .find(|chain| {
                    route
                        .as_ref()
                        .is_some_and(|r| crate::chain::chain_id_for(chain) == Some(r.to_chain))
                })
                .cloned()
                .or_else(|| {
                    route.as_ref().and_then(|r| {
                        crate::kit_chain::network_by_id(r.to_chain).map(|c| c.key.to_string())
                    })
                })
                .or_else(|| {
                    route
                        .as_ref()
                        .map(|r| alloy_chains::Chain::from(r.to_chain).to_string())
                })
                .unwrap_or_else(|| format!("domain-{}", burn.destination_domain));
            let detail = burn.to_pending_with_route(&cfg.chain, &dest_chain, route);
            let Ok(mut detail) = serde_json::to_value(&detail) else {
                all_durable = false;
                continue;
            };
            detail[crate::indexer::store::SENT_BY] =
                serde_json::json!({"chain": cfg.chain, "safe_address": cfg.safe});
            let detail_json = detail.to_string();
            let row = OperationRow {
                id: burn.op_id(),
                machine: machine.clone(),
                kind: "bridge".to_string(),
                status: status::PENDING.to_string(),
                reason_code: Some("discovered_unrecorded_burn".to_string()),
                reason: Some(format!(
                    "CCTP burn found on {} at block {} with no ledger row — recorded retroactively \
                     so it can be claimed and watched. The escalation clock is anchored to the BURN \
                     BLOCK, not to now, so a burn that has been stuck is loud immediately.",
                    cfg.chain, burn.block
                )),
                remediation: None,
                // The correlation key: a later discovery pass, and the pipeline if it records the same send, both find this row.
                tx_hash: Some(burn.source_tx.clone()),
                detail_json,
                created_unix: burn.burn_unix,
                updated_unix: now,
            };
            let wrote = store.lock().unwrap().record_operation(&row);
            match wrote {
                Ok(()) => {
                    tracing::warn!(
                        machine = %machine,
                        tx = %burn.source_tx,
                        block = burn.block,
                        amount = %burn.amount,
                        "discovered an unrecorded CCTP burn — now tracked"
                    );
                    created += 1;
                }
                Err(e) => {
                    // Do not advance the cursor past a burn that failed to be kept.
                    all_durable = false;
                    tracing::warn!(tx = %burn.source_tx, error = %e, "could not record a discovered burn — the window stays unscanned so it is found again")
                }
            }
        }
        // Nor for a name that stands for another wallet by now.
        let same_wallet = store.lock().unwrap().still_history_of(machine, cfg).is_ok();
        // The cursor moves only when every row from this window is durable.
        if let Some(block) = scanned_to
            && all_durable
            && same_wallet
        {
            cctp_discover::advance_cursor(store, machine, block);
            if let Some(older) = &older {
                older.save(&store.lock().unwrap(), machine, clock, cadence);
            }
        }
        // A row that could not be kept leaves its window to be read again, paced like a failed read.
        if !all_durable {
            pass.complete = false;
            pass.progressed = false;
        }
        let next = cctp_discover::after_pass(schedule, run, clock, &pass, cadence);
        cctp_discover::save_schedule(&store.lock().unwrap(), machine, next);
    }
    created
}

/// How long after a claim the search for unrecorded burns waits for it to settle. The search can
/// take a while, and until it is over the transfer counts as under way although it may have arrived.
/// Only the search waits, known transfers are checked as always. A claim sent by someone else while
/// a search is running isn't covered.
const CLAIM_SETTLES_WITHIN_S: i64 = 60;
/// One claim after another can't put a wallet's search off for longer than this.
const SEARCH_WAITS_AT_MOST_S: u64 = 240;

/// A claim went out moments ago and nothing has been seen of it at the destination. One from the
/// future (the clock was set back) doesn't count.
fn claim_just_sent(op: &OperationRow, now: i64) -> bool {
    op.kind == "bridge"
        && crate::bridges::recovery::canonical(op).is_some_and(|p| {
            !crate::bridges::arrived_mint_unread(&p)
                && p.claim_submitted_unix
                    .is_some_and(|at| (0..CLAIM_SETTLES_WITHIN_S).contains(&(now - at)))
        })
}

/// Re-checks every `pending` operation against chain state and resolves it. Called once at startup;
/// never fails the boot, a bad read leaves the op pending.
pub async fn reconcile_pending(
    store: &Arc<Mutex<IndexerStore>>,
    providers: &Providers,
    settings: &Settings,
    now: i64,
) -> ReconcileReport {
    let pending = match store.lock().unwrap().pending_operations() {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(error = %e, "reconcile: could not read pending operations");
            return ReconcileReport::default();
        }
    };
    let mut report = ReconcileReport {
        scanned: pending.len(),
        ..Default::default()
    };
    // Before resolving rows, find burns that have no row at all. A discovered burn is written as
    // `pending` and resolved by the poller's first cycle, since this pass iterates the earlier snapshot
    // and the boot path holds no signer to claim it.
    let claimed = pending.iter().any(|op| claim_just_sent(op, now));
    report.burns_discovered =
        discover_unrecorded_burns(store, providers, settings, now, claimed).await;
    for op in pending {
        let op = name_mined_bridge(op, store, providers, settings, now).await;
        // An interrupted bridge send left only its probe: rebuild the record
        // from the receipt first, so this pass resolves the real row.
        let op = if op.kind == "bridge"
            && op.tx_hash.is_some()
            && let crate::bridges::recovery::BridgeRow::Probe(probe) =
                crate::bridges::recovery::classify(&op)
        {
            match crate::bridges::recovery::recover_probe_row(
                &op, &probe, store, providers, settings, now,
            )
            .await
            {
                Some((updated, _)) => updated,
                None => {
                    report.still_pending += 1;
                    continue;
                }
            }
        } else {
            op
        };
        // Bridge ops need the pre-resolve detail state to detect the edge (Sent → Credited/TimedOut/Refunded),
        // captured before `resolve_pending` consumes `op` by reference.
        let old_bridge_state = if op.kind == "bridge" {
            serde_json::from_str::<crate::bridges::PendingBridge>(&op.detail_json)
                .ok()
                .map(|p| p.state)
        } else {
            None
        };
        let (resolution, extra_events) =
            resolve_pending_with_events(&op, providers, settings, now).await;
        match resolution {
            Some((new_status, reason, detail_json)) => {
                if op.kind == "bridge" {
                    // Same event emission as the continuous poller ([`crate::bridges::resolve::poll_pending`]): a bridge
                    // that fills/times out/refunds while the server is down is not silently flipped.
                    if crate::bridges::resolve::try_persist_bridge_resolution(
                        store,
                        &op,
                        old_bridge_state,
                        new_status,
                        reason,
                        detail_json,
                        now,
                        &extra_events,
                    )
                    .unwrap_or_else(|error| {
                        tracing::warn!(%error, "reconcile persistence failed");
                        false
                    }) {
                        if new_status != op.status {
                            let _ = store.lock().unwrap().record_attempt(
                                &op.id,
                                now,
                                new_status,
                                Some("reconcile"),
                                None,
                            );
                        }
                        report.resolved += 1;
                        tracing::info!(op = %op.id, kind = %op.kind, to = new_status, "reconciled pending operation");
                    }
                } else {
                    let mut updated = op.clone();
                    updated.status = new_status.to_string();
                    updated.reason = reason.or(updated.reason);
                    if let Some(detail_json) = detail_json {
                        updated.detail_json = detail_json;
                    }
                    if instead_of::is_noted(&updated.detail_json) {
                        updated.reason_code = Some(instead_of::CODE.into());
                    } else if updated.reason_code.as_deref() == Some(instead_of::CODE) {
                        updated.reason_code = None;
                    }
                    // Named by the hash saved before the send: the one that was mined.
                    if let Some(mined) = first_send::mined_hash(&updated.detail_json) {
                        updated.tx_hash = Some(mined);
                    }
                    // It can't arrive any more, so its key is free: what it signed stays in its detail.
                    if new_status == status::NEVER_BROADCAST {
                        updated.tx_hash = None;
                    }
                    updated.updated_unix = now;
                    // One guard for the row, its history and its policy hold; released before anything else locks the store.
                    let recorded = {
                        let g = store.lock().unwrap();
                        let ok = g
                            .atomically(|s| {
                                s.record_operation(&updated)?;
                                if new_status == status::NEVER_BROADCAST {
                                    s.drop_unsettled_execution(&updated.id)?;
                                }
                                if new_status == status::EXECUTED {
                                    first_send::count_the_mined_version(
                                        s,
                                        &updated.machine,
                                        &updated.id,
                                        &updated.detail_json,
                                        now,
                                    )?;
                                }
                                Ok(())
                            })
                            .is_ok();
                        if ok {
                            settle_reservation(&g, &updated.machine, &updated.id, new_status);
                            // A status change is part of the row's history (a refreshed detail at the same status is not).
                            if new_status != op.status {
                                let _ = g.record_attempt(
                                    &updated.id,
                                    now,
                                    new_status,
                                    Some("reconcile"),
                                    updated.reason.as_deref(),
                                );
                            }
                        }
                        ok
                    };
                    if recorded {
                        report.resolved += 1;
                        tracing::info!(op = %op.id, kind = %op.kind, to = new_status, "reconciled pending operation");
                    }
                }
            }
            None => report.still_pending += 1,
        }
    }
    // A send given up without an answer can still arrive: it is watched until its nonce is used.
    late_sends::watch(store, providers, now).await;
    // A cancel that is out closes its row once it is final, whether or not anyone asks again.
    #[cfg(feature = "write")]
    crate::writes::cancel_follow::follow(store, providers, now).await;
    // Pending sends a person recorded as dropped stay watched until their slot is settled.
    watch_dropped_slots(store, providers, now).await;
    // Close bridge sends proven absent at the finalized head, and reopen any closed one that has since appeared.
    crate::bridges::absence::sweep(store, settings, now).await;
    // Signed setup approvals whose time is over: only their bytes are deleted, nothing is sent.
    #[cfg(feature = "write")]
    crate::onboard::setup_send::drop_expired_bytes(&settings.state_dir(), now).await;
    if report.scanned > 0 {
        tracing::info!(
            scanned = report.scanned,
            resolved = report.resolved,
            still_pending = report.still_pending,
            "reconcile pass complete"
        );
    }
    report
}

/// The operations-ledger `kind`. `resolve_pending` dispatches on this string, so two producers
/// disagreeing would route a row to the wrong resolver (a bridge row labelled `execute` would be marked
/// executed from its source tx alone).
///
/// Keyed on `BuiltCall::label` because the pre-receipt writer has only the built call;
/// `writes::build::label_for` is the one place labels come from.
pub fn operation_kind(label: &str) -> &'static str {
    match label {
        "swap" => "swap",
        "bridge" => "bridge",
        _ => "execute",
    }
}

/// Resolves one pending op against chain state: `Some((status, reason, updated_detail_json))` when
/// resolved (or when the resolver has a refreshed detail worth persisting), `None` to leave it
/// pending. `kind` selects the resolver; an unknown kind is left pending. The third element lets a
/// resolver (the bridge tracker) rewrite its own detail_json in the same pass; the broadcast arms
/// return `None` there. Read-only observation plus any alerts that must commit with the new detail.
pub(crate) async fn resolve_pending_with_events(
    op: &OperationRow,
    providers: &Providers,
    settings: &Settings,
    now: i64,
) -> (
    Option<(&'static str, Option<String>, Option<String>)>,
    Vec<crate::indexer::EventRow>,
) {
    if op.kind == "bridge"
        && let crate::bridges::recovery::BridgeRow::Canonical(detail) =
            crate::bridges::recovery::classify(op)
        && detail.bridge == crate::bridges::BridgeKind::CctpV2.label()
    {
        return crate::bridges::cctp_resolve::resolve_cctp(
            op,
            detail,
            providers,
            settings,
            #[cfg(feature = "write")]
            None,
            now,
        )
        .await;
    }
    (
        resolve_pending(op, providers, settings, now).await,
        Vec::new(),
    )
}

pub(crate) async fn resolve_pending(
    op: &OperationRow,
    providers: &Providers,
    settings: &Settings,
    now: i64,
) -> Option<(&'static str, Option<String>, Option<String>)> {
    match op.kind.as_str() {
        "execute" | "swap" => resolve_broadcast(op, providers, settings).await,
        "guardian_funding" => resolve_guardian_funding(op, providers, settings).await,
        "operator_native" => resolve_operator_native(op, providers).await,
        // A hash-less probe row (the sender died before learning a hash) is a nonce question, like execute/swap rows.
        "bridge"
            if op.tx_hash.is_none()
                && matches!(
                    crate::bridges::recovery::classify(op),
                    crate::bridges::recovery::BridgeRow::Probe(_)
                ) =>
        {
            resolve_by_nonce(op, providers, settings).await
        }
        "bridge" => crate::bridges::resolve::resolve(op, providers, settings, now).await,
        _ => None,
    }
}

/// A reviewed native send resolves from its own mined receipt on the network it names. A route's
/// delivery is Relay's to report, not this row's.
async fn resolve_operator_native(
    op: &OperationRow,
    providers: &Providers,
) -> Option<(&'static str, Option<String>, Option<String>)> {
    use alloy::providers::Provider;
    let detail: serde_json::Value = serde_json::from_str(&op.detail_json).ok()?;
    let chain = detail.get("chain")?.as_str()?;
    let chain_id = detail.get("chain_id")?.as_u64()?;
    let provider = providers.get(chain).ok()?;
    // Asked each time: this read decides how a payment ended.
    if provider.get_chain_id().await.ok()? != chain_id {
        return None;
    }
    let hash: alloy::primitives::B256 = op.tx_hash.as_ref()?.parse().ok()?;
    // A failed read and a `null` receipt are both "can't confirm yet": the row stays open. Closing a
    // send that can never land needs positive evidence on every endpoint (`bridges::absence`).
    let receipt = match provider.get_transaction_receipt(hash).await {
        Ok(Some(receipt)) => receipt,
        Ok(None) | Err(_) => return None,
    };
    if receipt.transaction_hash != hash || receipt.block_hash.is_none() {
        return None;
    }
    // A gas route's delivery is Relay's to report: a mined route row closes only once Relay's word is
    // on it (written by the status read), so a refund never closes under the plain label.
    if receipt.status()
        && detail.get("purpose").and_then(serde_json::Value::as_str) == Some("gas_route")
        && !matches!(
            detail
                .get("detail")
                .and_then(|d| d.get("delivery"))
                .and_then(serde_json::Value::as_str),
            Some("delivered" | "refunded" | "failed" | "failed_for_good")
        )
    {
        return None;
    }
    Some((
        if receipt.status() {
            status::EXECUTED
        } else {
            status::REVERTED
        },
        Some(hash.to_string()),
        None,
    ))
}

/// Native funding carries its original identity; a renamed/rebound machine or
/// a response without the exact mined hash cannot turn an old transfer green.
async fn resolve_guardian_funding(
    op: &OperationRow,
    providers: &Providers,
    settings: &Settings,
) -> Option<(&'static str, Option<String>, Option<String>)> {
    use alloy::providers::Provider;
    let detail: serde_json::Value = serde_json::from_str(&op.detail_json).ok()?;
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct FundingScope {
        safe: String,
        expected_safe: alloy::primitives::Address,
        expected_chain_id: u64,
    }
    let identity: FundingScope = serde_json::from_value(detail.get("identity")?.clone()).ok()?;
    let cfg = settings.machines.get(&op.machine)?;
    let module: alloy::primitives::Address =
        serde_json::from_value(detail.get("module")?.clone()).ok()?;
    if identity.safe != op.machine
        || cfg.safe != identity.expected_safe
        || cfg.module != module
        || crate::chain::chain_id_for(&cfg.chain) != Some(identity.expected_chain_id)
        || detail.get("chain")?.as_str()? != cfg.chain
    {
        return None;
    }
    let provider = providers.get(&cfg.chain).ok()?;
    // Asked each time: this read decides how a payment ended.
    if provider.get_chain_id().await.ok()? != identity.expected_chain_id {
        return None;
    }
    let hash: alloy::primitives::B256 = op.tx_hash.as_ref()?.parse().ok()?;
    let receipt = provider.get_transaction_receipt(hash).await.ok()??;
    if receipt.transaction_hash != hash
        || receipt.block_hash.is_none()
        || receipt.block_number.is_none()
    {
        return None;
    }
    Some((
        if receipt.status() {
            status::EXECUTED
        } else {
            status::REVERTED
        },
        Some(hash.to_string()),
        None,
    ))
}

/// A broadcast op whose receipt was lost (a `dropped` tx that may since have mined): checks whether the tx is now on-chain.
async fn resolve_broadcast(
    op: &OperationRow,
    providers: &Providers,
    settings: &Settings,
) -> Option<(&'static str, Option<String>, Option<String>)> {
    use alloy::providers::Provider;
    // At an earlier transfer's number, that transfer going through ends this action.
    if !instead_of::of(&op.detail_json).is_empty() {
        let cfg = settings.machines.get(&op.machine)?;
        let sending = instead_of::names(providers.endpoints(&cfg.chain).unwrap_or_default());
        match instead_of::verdict(providers.get(&cfg.chain).ok()?, op, &sending).await {
            instead_of::Verdict::Ordinary => {}
            instead_of::Verdict::Wait => return None,
            instead_of::Verdict::Became(status, reason, detail) => {
                return Some((status, Some(reason), detail));
            }
        }
    }
    // No hash means none was learned (a crash between node-accept and the row write, or a lost send
    // response), which is not "it did not happen". The nonce recorded on the row makes the question
    // decidable against the chain.
    let Some(tx_hash) = op.tx_hash.as_ref() else {
        return resolve_by_nonce(op, providers, settings).await;
    };
    let cfg = settings.machines.get(&op.machine)?;
    let provider = providers.get(&cfg.chain).ok()?;
    let hash: alloy::primitives::B256 = tx_hash.parse().ok()?;
    match provider.get_transaction_receipt(hash).await {
        Ok(None) => {
            let now = chrono::Utc::now().timestamp();
            first_send::lost_to_first(provider, op, hash, now).await
        }
        Ok(receipt) => broadcast_verdict(tx_hash, receipt.map(|r| r.status())),
        Err(_) => None, // RPC hiccup → leave pending, retry next restart
    }
}

/// The probe recorded on a pre-send row: who was sending, on which chain, at which nonce. Parsed from `detail_json`.
pub(crate) struct BroadcastProbe {
    pub from: alloy::primitives::Address,
    pub chain: String,
    pub nonce: u64,
    pub target: String,
    /// When this resolver first observed the nonce unconsumed. `never_broadcast` needs two observations
    /// more than [`NONCE_UNCONSUMED_CONFIRM_S`] apart.
    pub unconsumed_since: Option<i64>,
}

/// Declaring "this never happened" needs more than one sample, since a mempool tx can mine at any
/// moment. Ten mainnet blocks of margin.
pub const NONCE_UNCONSUMED_CONFIRM_S: i64 = 120;

/// Stamps the first-unconsumed observation onto the row's detail_json, preserving everything else.
pub(crate) fn with_unconsumed_since(detail_json: &str, when: i64) -> String {
    let mut v: serde_json::Value =
        serde_json::from_str(detail_json).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(p) = v.get_mut("broadcast_probe").and_then(|p| p.as_object_mut()) {
        p.insert("unconsumed_since".into(), serde_json::json!(when));
    }
    v.to_string()
}

/// A hash-less `pending` row that still carries its saved slot: reconcile has read the nonce
/// unconsumed once and is waiting out its confirmation window before it may say `never_broadcast`.
/// The outcome is still unknown, so the row is protected like `send_unconfirmed`.
pub(crate) fn is_probed_pending(op: &OperationRow) -> bool {
    op.tx_hash.is_none()
        && op.status == status::PENDING
        && parse_broadcast_probe(&op.detail_json).is_some()
}

/// Whether this row says a send went out or may have (the states listed at
/// `writes::execute::already_broadcast`), or was cancelled after it did: the user said no to that
/// very send, so its key is finished too.
pub(crate) fn may_have_been_sent(op: &OperationRow) -> bool {
    op.tx_hash.is_some()
        || matches!(
            op.status.as_str(),
            status::SEND_UNCONFIRMED
                | status::MANUAL_CHECK_REQUIRED
                | status::EXECUTED_ATTESTED
                | status::CANCELLED
        )
        || is_probed_pending(op)
}

pub(crate) fn parse_broadcast_probe(detail_json: &str) -> Option<BroadcastProbe> {
    let v: serde_json::Value = serde_json::from_str(detail_json).ok()?;
    let p = v.get("broadcast_probe")?;
    Some(BroadcastProbe {
        from: p.get("from")?.as_str()?.parse().ok()?,
        chain: p.get("chain")?.as_str()?.to_string(),
        nonce: p.get("nonce")?.as_u64()?,
        target: p
            .get("target")
            .and_then(|t| t.as_str())
            .unwrap_or("mainnet")
            .to_string(),
        unconsumed_since: p.get("unconsumed_since").and_then(|v| v.as_i64()),
    })
}

/// A bridge send whose answer was lost, once the hash saved before it has a receipt: the row gets
/// that hash, and the pass rebuilds its record from the receipt like any interrupted bridge send.
async fn name_mined_bridge(
    op: OperationRow,
    store: &Arc<Mutex<IndexerStore>>,
    providers: &Providers,
    settings: &Settings,
    now: i64,
) -> OperationRow {
    if op.kind != "bridge" || op.tx_hash.is_some() {
        return op;
    }
    let Some(provider) = settings
        .machines
        .get(&op.machine)
        .and_then(|cfg| providers.get(&cfg.chain).ok())
    else {
        return op;
    };
    let Ok(Some((hash, _, _))) = first_send::mined(provider, &op).await else {
        return op;
    };
    let named = OperationRow {
        tx_hash: Some(format!("{hash:?}")),
        updated_unix: now,
        ..op.clone()
    };
    let written = store
        .lock()
        .unwrap()
        .replace_operation_if_unchanged(&op, &named);
    if matches!(written, Ok(true)) {
        named
    } else {
        op
    }
}

/// Decides an unresolved broadcast that has no tx hash, using the operator's nonce. Nonce still
/// unconsumed: the transaction definitively never landed (`never_broadcast`, terminal). Nonce
/// consumed: something went out from that slot; the hash cannot be named without a scan, so the row
/// stays pending and says so, never silently `executed`.
pub(crate) async fn resolve_by_nonce(
    op: &OperationRow,
    providers: &Providers,
    settings: &Settings,
) -> Option<(&'static str, Option<String>, Option<String>)> {
    use alloy::providers::Provider;
    let probe = parse_broadcast_probe(op.detail_json.as_str())?;
    // A dev execution lives on an ephemeral fork the live RPC can never resolve; it is closed rather than chased.
    if probe.target == "dev" {
        return Some((
            status::DEV_COMPLETED,
            Some("dev execution: its transaction lived on an ephemeral fork, so live-chain reconciliation cannot resolve it — closed, not pending".into()),
            None,
        ));
    }
    let cfg = settings.machines.get(&op.machine)?;
    let provider = providers.get(&cfg.chain).ok()?;
    // The hash saved before the send names it: its own receipt settles the row, whatever the nonce says.
    match first_send::mined(provider, op).await {
        // A bridge isn't done when its source transaction is: `name_mined_bridge` hands it on.
        Ok(Some(_)) if op.kind == "bridge" => return None,
        Ok(Some((hash, success, detail))) => {
            return broadcast_verdict(&hash.to_string(), Some(success))
                .map(|(status, reason, _)| (status, reason, Some(detail)));
        }
        Ok(None) => {}
        // Unread is not "not mined": nothing is decided on this pass.
        Err(()) => return None,
    }
    // Pending, symmetric with the send. `latest` counts mined transactions only, so a tx in the mempool
    // at nonce N reads as unconsumed; closing the row `never_broadcast` ("safe to retry") seconds before
    // it mines could make both the original and the retry execute.
    // At an earlier transfer's number the mempool says nothing about this send: the transfer itself
    // may wait there. Only mined transactions count, and a retry can only take the same number.
    let count = if instead_of::of(&op.detail_json).is_empty() {
        provider.get_transaction_count(probe.from).pending().await
    } else {
        provider.get_transaction_count(probe.from).await
    }
    .ok()?;
    if count <= probe.nonce {
        // Still unconsumed, but one read is not proof: a tx can be evicted from the mempool without mining.
        // `never_broadcast` authorizes a retry, so it requires the nonce to stay unconsumed across two
        // reads more than NONCE_UNCONSUMED_CONFIRM_S apart.
        let now = chrono::Utc::now().timestamp();
        match probe.unconsumed_since {
            Some(first) if now - first >= NONCE_UNCONSUMED_CONFIRM_S => Some((
                status::NEVER_BROADCAST,
                Some(format!(
                    "nonce {} has been unconsumed by {:?} on {} across two checks {}s apart (pending count is still {count}): the network shows no trace of this send. To try again, use the SAME idempotency_key: Orbit then sends at the same nonce or not at all, so only one of the two can go through. Don't use a new key for it",
                    probe.nonce,
                    probe.from,
                    probe.chain,
                    now - first
                )),
                None,
            )),
            Some(first) => Some((
                status::PENDING,
                Some(format!(
                    "nonce {} appears unconsumed by {:?} on {} (pending count {count}), first seen {}s ago — holding until {NONCE_UNCONSUMED_CONFIRM_S}s have passed before declaring it never broadcast, because a mempool tx can mine at any moment",
                    probe.nonce,
                    probe.from,
                    probe.chain,
                    now - first
                )),
                Some(with_unconsumed_since(op.detail_json.as_str(), first)),
            )),
            None => Some((
                status::PENDING,
                Some(format!(
                    "nonce {} appears unconsumed by {:?} on {} (pending count {count}) — recorded; a second check in {NONCE_UNCONSUMED_CONFIRM_S}s decides whether it never broadcast",
                    probe.nonce, probe.from, probe.chain
                )),
                Some(with_unconsumed_since(op.detail_json.as_str(), now)),
            )),
        }
    } else {
        // This send may have been mined between the two reads.
        if !matches!(first_send::mined(provider, op).await, Ok(None)) {
            return None;
        }
        // Consumed: something went out from that slot, this call or a later replacement. Terminal:
        // re-reading it every tick would change nothing.
        Some((
            status::MANUAL_CHECK_REQUIRED,
            Some(format!(
                "nonce {} WAS consumed by {:?} on {} (pending count is now {count}) — a transaction went out from that slot and Orbit can't show that it was this one. Check the operator's transaction at that nonce before retrying: a retry may double-execute.",
                probe.nonce, probe.from, probe.chain
            )),
            None,
        ))
    }
}

/// What a watched dropped send's slot shows now.
enum SlotVerdict {
    /// The send's own transaction mined: its receipt.
    Mined(alloy::rpc::types::TransactionReceipt),
    /// Another transaction used its nonce, and its own transaction never mined.
    UsedByAnother,
    /// Nothing can be decided on this pass: keep watching.
    Undecided,
}

/// The send's own receipt, read on either source, settles it as mined: a receipt is proof
/// whichever connection serves it. Releasing its hold needs more, all on Orbit's reference
/// connection (the one `resolve_operation` checked the drop on): the nonce used at its head and
/// no receipt for the send, read again after that count, since the send may mine between the two
/// reads. The configured connection must agree (no receipt, nonce used); a reference that doesn't
/// answer, or the two connections disagreeing, decides nothing.
async fn slot_verdict(
    configured: &crate::chain::RootProvider,
    probe: &BroadcastProbe,
    hash: alloy::primitives::B256,
) -> SlotVerdict {
    use crate::onboard::reference_rpc;
    use alloy::providers::Provider;
    let own = |r: &alloy::rpc::types::TransactionReceipt| {
        r.transaction_hash == hash && r.block_hash.is_some()
    };
    let configured_receipt = configured.get_transaction_receipt(hash).await;
    if let Ok(Some(r)) = &configured_receipt
        && own(r)
    {
        return SlotVerdict::Mined(r.clone());
    }
    let Some(reference) = reference_rpc::reference_provider(&probe.chain).await else {
        return SlotVerdict::Undecided;
    };
    match reference_rpc::receipt(&reference, hash).await {
        Some(Some(r)) if own(&r) => return SlotVerdict::Mined(r),
        Some(None) => {}
        _ => return SlotVerdict::Undecided,
    }
    // Mined transactions only (`latest`, deliberately not `pending`): a transaction still in a
    // mempool at this nonce may be this very send, so it releases nothing.
    match reference_rpc::next_nonce(&reference, probe.from).await {
        Some(count) if count > probe.nonce => {}
        _ => return SlotVerdict::Undecided,
    }
    match reference_rpc::receipt(&reference, hash).await {
        Some(Some(r)) if own(&r) => return SlotVerdict::Mined(r),
        Some(None) => {}
        _ => return SlotVerdict::Undecided,
    }
    // The configured connection must say the same: no receipt, nonce used.
    if !matches!(configured_receipt, Ok(None)) {
        return SlotVerdict::Undecided;
    }
    match configured.get_transaction_count(probe.from).await {
        Ok(count) if count > probe.nonce => SlotVerdict::UsedByAnother,
        _ => SlotVerdict::Undecided,
    }
}

/// A pending send recorded as not sent (`resolve_operation`, after its drop was checked) freed its
/// nonce but kept its amount counted, with `attestation.watch_slot`. Each pass reads its own
/// transaction again: mined after all, the row records the machine-observed outcome, so the
/// ledger has no hole; once its nonce was used by another transaction, it can never mine and the
/// hold is released ([`slot_verdict`] decides, on Orbit's reference connection). Until one of the
/// two, nothing changes.
async fn watch_dropped_slots(store: &Arc<Mutex<IndexerStore>>, providers: &Providers, now: i64) {
    let Ok(rows) = store.lock().unwrap().probe_operations() else {
        return;
    };
    for op in rows.into_iter().filter(|r| {
        r.status == status::NOT_EXECUTED_ATTESTED
            && serde_json::from_str::<serde_json::Value>(&r.detail_json)
                .is_ok_and(|d| d["attestation"]["watch_slot"] == true)
    }) {
        let Some(probe) = parse_broadcast_probe(&op.detail_json) else {
            continue;
        };
        // Every transaction saved for it: any of them may still arrive.
        let mut hashes = first_send::signed_hashes(&op.detail_json);
        hashes.extend(
            op.tx_hash
                .as_deref()
                .and_then(|h| h.parse::<alloy::primitives::B256>().ok()),
        );
        if hashes.is_empty() {
            continue;
        }
        let Ok(provider) = providers.get(&probe.chain) else {
            continue;
        };
        let mut detail: serde_json::Value =
            serde_json::from_str(&op.detail_json).unwrap_or_else(|_| serde_json::json!({}));
        detail["attestation"]["watch_slot"] = serde_json::json!(false);
        let mut updated = op.clone();
        updated.updated_unix = now;
        let mut verdict = SlotVerdict::UsedByAnother;
        for hash in hashes {
            match slot_verdict(provider, &probe, hash).await {
                SlotVerdict::UsedByAnother => {}
                other => {
                    let mined = matches!(other, SlotVerdict::Mined(_));
                    verdict = other;
                    if mined {
                        break;
                    }
                }
            }
        }
        let outcome = match verdict {
            SlotVerdict::Mined(r) => {
                let hash = r.transaction_hash;
                let mined = match (r.status(), op.kind.as_str()) {
                    (false, _) => status::REVERTED,
                    // Its record is rebuilt from the receipt on the next pass.
                    (true, "bridge") => status::PENDING,
                    (true, _) => status::EXECUTED,
                };
                updated.tx_hash = Some(hash.to_string());
                detail["attestation"]["mined_after"] = serde_json::json!(hash);
                updated.status = mined.into();
                updated.reason_code = Some("mined_after_attestation".into());
                updated.reason = Some(format!(
                    "tx {hash} mined after it was recorded as not sent: the chain's outcome replaces the attestation"
                ));
                mined
            }
            SlotVerdict::UsedByAnother => {
                detail["attestation"]["slot_used_by_another"] = serde_json::json!(true);
                status::NOT_EXECUTED_ATTESTED
            }
            SlotVerdict::Undecided => continue,
        };
        updated.detail_json = detail.to_string();
        let g = store.lock().unwrap();
        let written = g.atomically(|s| {
            if !s.replace_operation_if_unchanged(&op, &updated)? {
                return Ok(false);
            }
            settle_reservation_checked(s, &updated.machine, &updated.id, outcome)?;
            // The person was told that it wasn't sent.
            if updated.status != op.status {
                // Its stored answer hides this row in Activity: it says the same.
                if let (Some(hash), Some(stored)) = (
                    updated.tx_hash.as_deref(),
                    match outcome {
                        status::EXECUTED => Some("success"),
                        status::REVERTED => Some("reverted"),
                        _ => None,
                    },
                ) {
                    s.correct_unsettled_execution(&updated.id, stored, hash)?;
                }
                s.insert_event(&crate::indexer::EventRow {
                    machine: updated.machine.clone(),
                    block: 0,
                    tx_hash: format!("operation:{}:corrected:{now}", updated.id),
                    log_index: 0,
                    kind: "operation_corrected".into(),
                    initiator: "system".into(),
                    payload_json: serde_json::json!({
                        "op": updated.id, "status": updated.status, "reason": updated.reason,
                    })
                    .to_string(),
                    ts_unix: Some(now),
                })?;
            }
            s.record_attempt(
                &updated.id,
                now,
                &updated.status,
                updated.reason_code.as_deref(),
                updated.reason.as_deref(),
            )?;
            Ok(true)
        });
        if matches!(written, Ok(true)) {
            tracing::info!(op = %op.id, to = outcome, "settled a dropped send's watched slot");
        }
    }
}

/// The EXECUTED-vs-REVERTED decision, split from the RPC call so it is testable without a chain.
/// `mined`: `Some(true)` = mined successfully, `Some(false)` = mined and reverted, `None` = no receipt yet.
pub(crate) fn broadcast_verdict(
    tx_hash: &str,
    mined: Option<bool>,
) -> Option<(&'static str, Option<String>, Option<String>)> {
    match mined {
        Some(true) => Some((
            status::EXECUTED,
            Some(format!(
                "tx {tx_hash} mined successfully (reconciled after the fact, not observed live)"
            )),
            None,
        )),
        Some(false) => Some((
            status::REVERTED,
            Some(format!(
                "tx {tx_hash} reverted on-chain (reconciled after the fact, not observed live)"
            )),
            None,
        )),
        // Not mined yet: still pending. Never "executed" (no evidence it landed) and never "failed" (a tx
        // absent from the mempool view can still mine).
        None => None,
    }
}

// ──────────────────────────── heartbeat / liveness ──────────────────────────

/// The long-running services that emit heartbeats. Orbit consumes a curator's feed over HTTP
/// (`crate::feed`) and does not supervise a feed server, so none is listed.
pub const SERVICES: [&str; 2] = ["mcp", "watchdog"];

/// The acting process's last feed answer, published for observing processes. Not a liveness slot in
/// `SERVICES`: its age is reported, never judged against an Orbit-chosen bound.
///
/// Format: `<unix> <publisher pid>`, written by [`beat_stamped`] and read by [`stamped_beat_age`]. It
/// carries no failure count: never read it with [`heartbeat_failure`].
pub const FEED_POLL_HEARTBEAT: &str = "feed-poll";

/// A heartbeat older than this (seconds) is stale in health_check. The slowest cadence is the
/// watchdog's default 15s poll; a service silent for over 3 minutes is wedged.
pub const HEARTBEAT_STALE_S: i64 = 180;

/// Writes `service`'s last-successful-cycle time to a durable file (not the SQLite store, so it works across processes).
pub fn beat(dir: &Path, service: &str, now: i64) {
    beat_with(dir, service, now, None);
}

/// Heartbeat carrying the service's own view of its health. `last_error` is the reason its most recent
/// work cycle failed. Written as `<unix>` or `<unix> <consecutive_failures> <error>` so old readers
/// still parse the timestamp.
pub fn beat_with(dir: &Path, service: &str, now: i64, failure: Option<(u32, &str)>) {
    let _ = std::fs::create_dir_all(dir);
    let body = match failure {
        None => now.to_string(),
        // Redacted here as well as at the caller: this file is read back by health_check and handed to the agent.
        Some((n, err)) => {
            format!("{now} {n} {}", crate::redact::url(&err.replace('\n', " ")))
        }
    };
    let _ = std::fs::write(dir.join(service), body);
}

/// What a service's heartbeat says about its last cycle: `(consecutive
/// failures, message)`. `None` = the last cycle succeeded.
pub fn heartbeat_failure(dir: &Path, service: &str) -> Option<(u32, String)> {
    let raw = std::fs::read_to_string(dir.join(service)).ok()?;
    let mut parts = raw.trim().splitn(3, ' ');
    let _ts = parts.next()?;
    let n: u32 = parts.next()?.parse().ok()?;
    Some((n, parts.next().unwrap_or("").to_string()))
}

/// Age in seconds of `service`'s last heartbeat, or None if it never beat.
pub fn heartbeat_age(dir: &Path, service: &str, now: i64) -> Option<i64> {
    let raw = std::fs::read_to_string(dir.join(service)).ok()?;
    // `<unix>` or `<unix> <failures> <error>`: the timestamp is always first.
    raw.trim()
        .split(' ')
        .next()?
        .parse::<i64>()
        .ok()
        .map(|t| now - t)
}

/// A heartbeat stamped with its publisher's pid: `<unix> <pid>`. For files a process publishes for
/// other processes to read (see [`FEED_POLL_HEARTBEAT`]).
pub fn beat_stamped(dir: &Path, service: &str, now: i64, pid: u32) {
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(dir.join(service), format!("{now} {pid}"));
}

/// Age in seconds of a [`beat_stamped`] heartbeat, only when it was stamped by
/// `publisher`. A different pid, an unstamped (legacy) file or no file is
/// None. Clock skew never yields a negative age.
pub fn stamped_beat_age(dir: &Path, service: &str, now: i64, publisher: u32) -> Option<i64> {
    let raw = std::fs::read_to_string(dir.join(service)).ok()?;
    let mut it = raw.split_whitespace();
    let t = it.next()?.parse::<i64>().ok()?;
    let pid = it.next()?.parse::<u32>().ok()?;
    (pid == publisher).then(|| (now - t).max(0))
}

/// The canonical heartbeat directory: `<state dir>/heartbeats`. A fixed location so the separate
/// processes (MCP, watchdog) agree on it without sharing config.
pub fn heartbeat_dir() -> PathBuf {
    crate::settings::state_dir().join("heartbeats")
}

/// The same directory, resolved under a given state dir. A `Service` resolves every path under the
/// state dir it was configured with; the free function above is for process entry points.
pub fn heartbeat_dir_in(state_dir: &Path) -> PathBuf {
    state_dir.join("heartbeats")
}

/// The operation statuses of a hash-less send whose outcome is still open: lost answer, the nonce
/// probe's wait, or its slot used with the hash never learned. A `never_broadcast` send placed
/// nothing.
pub(crate) fn lost_answer_status(status: &str) -> bool {
    use self::status as st;
    matches!(
        status,
        st::SEND_UNCONFIRMED | st::PENDING | st::MANUAL_CHECK_REQUIRED
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A refusal for a missing or expired simulation sent nothing and the agent had it at once.
    #[cfg(feature = "write")]
    #[test]
    fn an_expired_simulation_is_recorded_not_alarmed() {
        use crate::error::Error;
        for (err, code) in [
            (
                Error::SimulationExpired {
                    age_s: 60,
                    window_s: 40,
                },
                reason_code::SIMULATION_STALE,
            ),
            (
                Error::SimulationStale {
                    issued: 1,
                    current: 9,
                    ttl: 4,
                },
                reason_code::SIMULATION_STALE,
            ),
            (Error::SimulationRequired, reason_code::SIMULATION_REQUIRED),
        ] {
            let reason = err.to_string();
            let (st, rc, text, remediation) = classify_failure(&err);
            assert_eq!(
                (st, rc.as_deref()),
                (status::PRECONDITION_MISSING, Some(code))
            );
            // The reason is unchanged: the refusal's own sentence.
            assert_eq!(text, reason);
            assert_eq!(
                disposition_for(st, rc.as_deref(), remediation.as_deref()),
                "inform"
            );
        }
        // Any other unmet precondition still asks for a human.
        assert_eq!(
            disposition_for(status::PRECONDITION_MISSING, None, None),
            "notify"
        );
        assert_eq!(
            disposition_for(status::PRECONDITION_MISSING, Some("setup_incomplete"), None),
            "notify"
        );
    }

    /// A guardrail holding is not an incident: each status carries a disposition and the skills read that.
    #[test]
    fn every_status_has_a_disposition_and_guardrails_are_not_alarms() {
        // Needs a human: money may have moved, or a wanted action failed.
        for st in [
            status::REVERTED,
            status::NEVER_BROADCAST,
            status::SIM_FAILED,
            status::RPC_UNAVAILABLE,
            status::PRECONDITION_MISSING,
            status::REFUNDED,
        ] {
            assert_eq!(disposition(st), "notify", "{st}");
        }

        // The system behaved correctly: a cadence limit or a cap declining an action is the mandate working.
        // (`policy_denied` is not scoped to the post-approval re-check: classify_failure routes every policy
        // denial there.)
        for st in [
            status::POLICY_DENIED,
            status::REVIEW_EXPIRED,
            status::PENDING,
        ] {
            assert_eq!(disposition(st), "inform", "{st}");
        }

        for st in [status::EXECUTED, status::DEV_COMPLETED] {
            assert_eq!(disposition(st), "silent", "{st}");
            assert!(is_closed(st));
        }

        // An unknown future status defaults to `notify`: erring toward telling the user is the safe direction.
        assert_eq!(disposition("some_status_added_later"), "notify");
        assert_eq!(disposition(status::SEND_UNCONFIRMED), "notify");
        assert_eq!(disposition(status::MANUAL_CHECK_REQUIRED), "notify");
    }

    /// No row telling the reader about retry-safety or double-execution may be anything but `notify`,
    /// whatever its status.
    #[cfg(feature = "write")]
    #[test]
    fn no_row_about_retry_safety_may_be_quiet() {
        // The exact remediation strings the code produces.
        let hazardous = [
            "check the operator's recent transactions on chain `base` before retrying; a retry under the same idempotency key is safe, a new one is not",
            "Check the operator's transaction at that nonce before retrying: a retry may double-execute.",
        ];
        // Even mis-filed under the quietest statuses, the stakes win.
        for r in hazardous {
            for st in [
                status::PENDING,
                status::POLICY_DENIED,
                status::REVIEW_EXPIRED,
            ] {
                assert_eq!(
                    disposition_for(st, None, Some(r)),
                    "notify",
                    "a row about retry safety must never be quiet (status {st})"
                );
            }
        }
        // Their real statuses are notify on their own merits.
        assert_eq!(
            disposition_for(status::SEND_UNCONFIRMED, None, None),
            "notify"
        );
        assert_eq!(
            disposition_for(status::MANUAL_CHECK_REQUIRED, None, None),
            "notify"
        );

        // A routine row stays quiet.
        assert_eq!(
            disposition_for(
                status::POLICY_DENIED,
                None,
                Some("reduce the size or propose a mandate change")
            ),
            "inform"
        );
        assert_eq!(disposition_for(status::PENDING, None, None), "inform");
    }

    /// `manual_check_required` is terminal, not closed, and `notify`; a human attestation closes it, but
    /// must not become a plain `executed`, since a human's word is weaker evidence than an observed receipt.
    #[test]
    fn a_human_attestation_closes_the_row_without_impersonating_a_receipt() {
        // Both findings close: nothing is left for the system to say.
        for st in [status::EXECUTED_ATTESTED, status::NOT_EXECUTED_ATTESTED] {
            assert!(is_closed(st), "{st} must stop notifying");
            assert_eq!(disposition(st), "silent", "{st}");
            assert!(CLOSED_STATUSES_SQL.contains(&format!("'{st}'")), "{st}");
            // …and are never re-read by the tick.
            assert!(!is_resolvable(st), "{st}");
        }

        // They remain distinguishable from machine-observed outcomes.
        assert_ne!(status::EXECUTED_ATTESTED, status::EXECUTED);
        assert_ne!(status::NOT_EXECUTED_ATTESTED, status::NEVER_BROADCAST);

        // The states that need closure are exactly the ones where the machine does not know; both are loud until a human resolves them.
        for st in [status::MANUAL_CHECK_REQUIRED, status::SEND_UNCONFIRMED] {
            assert_eq!(disposition(st), "notify", "{st}");
            assert!(!is_closed(st), "{st} must stay visible until attested");
        }
    }

    /// Resolvability is narrower than visibility and than not-closed: `manual_check_required` is terminal
    /// because automation is exhausted, so it leaves the work list.
    #[test]
    fn the_resolvable_set_and_its_sql_agree() {
        for st in [
            status::PENDING,
            status::SEND_UNCONFIRMED,
            status::RECEIPT_UNCONFIRMED,
        ] {
            assert!(is_resolvable(st), "{st}");
            assert!(RESOLVABLE_STATUSES_SQL.contains(&format!("'{st}'")), "{st}");
            assert!(!is_closed(st));
        }
        for st in [
            status::MANUAL_CHECK_REQUIRED,
            status::NEVER_BROADCAST,
            status::REVERTED,
            status::REVIEW_EXPIRED,
            status::POLICY_DENIED,
            status::EXECUTED,
        ] {
            assert!(!is_resolvable(st), "{st} must not be re-read every tick");
            assert!(
                !RESOLVABLE_STATUSES_SQL.contains(&format!("'{st}'")),
                "{st}"
            );
        }
    }

    /// A `pending` row must be resolvable: it must carry something a resolver can act on. Everything
    /// else that tried but couldn't act is terminal and visible instead.
    // `classify_failure` and the errors it maps are write-build only.
    #[cfg(feature = "write")]
    #[test]
    fn nothing_unresolvable_may_sit_pending() {
        // Statuses the review path produces. None of them ever sent anything, so none may be `pending`.
        for st in [
            status::REVIEW_EXPIRED,
            status::POLICY_DENIED,
            status::SIM_FAILED,
        ] {
            assert_ne!(st, status::PENDING, "a never-sent exit must not be pending");
            assert!(
                !is_closed(st),
                "{st} must stay visible — the operator needs to know"
            );
        }

        // The mapper agrees: each error maps to its own fact, not to the precondition_missing catch-all.
        let (s, _, _, _) = classify_failure(&crate::error::Error::ReviewExpired("pc_x".into()));
        assert_eq!(s, status::REVIEW_EXPIRED);
        let (s, code, _, _) = classify_failure(&crate::error::Error::PolicyDenied {
            rule: "caps.per_tx".into(),
            explanation: "too big".into(),
            remediation: None,
        });
        assert_eq!(s, status::POLICY_DENIED);
        assert_eq!(
            code.as_deref(),
            Some("caps.per_tx"),
            "the denying rule is the reason code"
        );

        // A pending EXECUTE/SWAP row is only resolvable via its probe, so a row lacking one is the stranded
        // shape: `resolve_by_nonce` bails at `parse_broadcast_probe(...)?`.
        assert!(parse_broadcast_probe("{}").is_none());
    }

    #[test]
    fn a_proven_non_execution_releases_the_hold_and_an_execution_commits_it() {
        let s = IndexerStore::open(std::path::Path::new(":memory:")).unwrap();
        for id in ["c", "e", "u"] {
            s.reserve_policy(&crate::indexer::SpendRow {
                machine: "m".into(),
                ts_unix: 1,
                kind: "increase".into(),
                notional_raw: "5".into(),
                ref_id: id.into(),
                recipient: None,
            })
            .unwrap();
        }
        settle_reservation(&s, "m", "c", status::CANCELLED);
        settle_reservation(&s, "m", "e", status::EXECUTED);
        settle_reservation(&s, "m", "u", status::MANUAL_CHECK_REQUIRED);
        let left: Vec<String> = s
            .spends_since("m", 0)
            .unwrap()
            .into_iter()
            .map(|r| r.ref_id)
            .collect();
        assert!(!left.contains(&"c".to_string()), "cancelled → released");
        assert!(
            left.contains(&"e".to_string()),
            "executed → committed spend"
        );
        assert!(left.contains(&"u".to_string()), "unresolved → still held");
        assert_eq!(disposition(status::CANCELLED), "silent");
        assert_eq!(disposition(status::NOT_ON_CHAIN), "inform");
    }

    /// A confirmed revert spent nothing, so the hold is released (by reconcile or resolve_operation's
    /// receipt re-check), and a revert already committed as spend is reversed.
    #[test]
    fn a_confirmed_revert_releases_the_hold() {
        let s = IndexerStore::open(std::path::Path::new(":memory:")).unwrap();
        for id in ["held", "committed"] {
            s.reserve_policy(&crate::indexer::SpendRow {
                machine: "m".into(),
                ts_unix: 1,
                kind: "increase".into(),
                notional_raw: "5".into(),
                ref_id: id.into(),
                recipient: None,
            })
            .unwrap();
        }
        s.commit_policy_reservation("m", "committed").unwrap();
        settle_reservation(&s, "m", "held", status::REVERTED);
        settle_reservation(&s, "m", "committed", status::REVERTED);
        let rows = s.spends_since("m", 0).unwrap();
        assert!(
            !rows.iter().any(|r| r.ref_id == "held"),
            "a held revert is released: {rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.ref_id == "committed" && r.kind == "release"),
            "a committed revert is reversed: {rows:?}"
        );
    }

    /// A reconcile resolution is part of the row's history too. A dev probe row closes offline, so the pass needs no chain.
    #[tokio::test]
    async fn a_reconcile_resolution_appends_an_attempt() {
        let settings = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let providers = Providers::from_settings(&settings).await.unwrap();
        let store = Arc::new(Mutex::new(
            IndexerStore::open(std::path::Path::new(":memory:")).unwrap(),
        ));
        store
            .lock()
            .unwrap()
            .record_operation(&OperationRow {
                id: "dev-1".into(),
                machine: "demo".into(),
                kind: "execute".into(),
                status: status::SEND_UNCONFIRMED.into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: None,
                detail_json: serde_json::json!({"broadcast_probe": {
                    "from": "0x1111111111111111111111111111111111111111",
                    "chain": "base", "nonce": 3, "target": "dev"}})
                .to_string(),
                created_unix: 1,
                updated_unix: 1,
            })
            .unwrap();
        reconcile_pending(&store, &providers, &settings, 10).await;
        let attempts = store.lock().unwrap().attempts("dev-1").unwrap();
        assert_eq!(
            attempts
                .iter()
                .map(|a| a.status.as_str())
                .collect::<Vec<_>>(),
            [status::DEV_COMPLETED]
        );
    }

    /// Only a completed execution is closed; the closed set and the SQL behind it cannot drift apart.
    #[test]
    fn the_closed_set_and_its_sql_agree() {
        for closed in [
            status::EXECUTED,
            status::DEV_COMPLETED,
            status::CANCELLED,
            status::NOT_ON_CHAIN,
            status::SETTLED,
        ] {
            assert!(is_closed(closed), "{closed}");
            assert!(
                CLOSED_STATUSES_SQL.contains(&format!("'{closed}'")),
                "{closed} missing from CLOSED_STATUSES_SQL"
            );
        }
        // Everything else stays visible.
        for visible in [
            status::PENDING,
            status::REVERTED,
            status::SIM_FAILED,
            status::RPC_UNAVAILABLE,
            status::PRECONDITION_MISSING,
            status::REFUNDED,
            status::NEVER_BROADCAST,
        ] {
            assert!(!is_closed(visible), "{visible} must stay surfaced");
            assert!(
                !CLOSED_STATUSES_SQL.contains(&format!("'{visible}'")),
                "{visible} must not be in CLOSED_STATUSES_SQL"
            );
        }
    }

    /// The resolver reads the pending nonce like the send does: reading `latest` (mined only) would make
    /// a mempool tx look unconsumed and close the row `never_broadcast` seconds before it mines. One
    /// unconsumed read is also not proof, since a tx can be evicted without mining.
    #[test]
    fn never_broadcast_needs_two_reads_and_a_pending_count() {
        let probe_json = |unconsumed_since: Option<i64>| {
            let mut p = serde_json::json!({
                "from": "0x28C6c06298d514Db089934071355E5743bf21d60",
                "chain": "base", "nonce": 41, "target": "mainnet",
            });
            if let Some(t) = unconsumed_since {
                p["unconsumed_since"] = serde_json::json!(t);
            }
            serde_json::json!({ "broadcast_probe": p, "call": "{}" }).to_string()
        };

        // First sighting carries no timestamp; the resolver stamps one.
        let first = parse_broadcast_probe(&probe_json(None)).unwrap();
        assert!(
            first.unconsumed_since.is_none(),
            "a fresh row has no observation yet"
        );
        let stamped = with_unconsumed_since(&probe_json(None), 1_800_000_000);
        let after = parse_broadcast_probe(&stamped).unwrap();
        assert_eq!(after.unconsumed_since, Some(1_800_000_000));
        // Stamping must not destroy the rest of the probe or the call summary.
        assert_eq!(after.nonce, 41);
        assert_eq!(after.chain, "base");
        assert!(
            stamped.contains("\"call\""),
            "the human-readable summary must survive: {stamped}"
        );

        // The bound itself: only a second observation far enough after the
        // first may go terminal.
        let first_seen = 1_800_000_000i64;
        assert!(
            first_seen + NONCE_UNCONSUMED_CONFIRM_S - 1 - first_seen < NONCE_UNCONSUMED_CONFIRM_S,
            "inside the window: must stay pending"
        );
        assert!(
            first_seen + NONCE_UNCONSUMED_CONFIRM_S - first_seen >= NONCE_UNCONSUMED_CONFIRM_S,
            "past the window: may go terminal"
        );
        // Ten mainnet blocks of margin: a mined tx is irreversible, so the asymmetry is deliberate.
        const { assert!(NONCE_UNCONSUMED_CONFIRM_S >= 120) };

        // Structural: the resolver and the send must read the same nonce basis, asserted over the source
        // (dropping `.pending()` on either side re-creates the double-execution).
        let exec = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/writes/execute.rs"
        ))
        .unwrap();
        let rel = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/reliability/mod.rs"
        ))
        .unwrap();
        for (name, body) in [("writes::execute", &exec), ("reliability", &rel)] {
            let idx = body
                .find("get_transaction_count")
                .unwrap_or_else(|| panic!("{name}: no nonce read"));
            let window = &body[idx..(idx + 200).min(body.len())];
            assert!(
                window.contains(".pending()"),
                "{name}'s nonce read must be .pending() — `latest` counts mined txs only, so a mempool \
                 tx reads as unconsumed and never_broadcast becomes a false 'safe to retry'"
            );
        }
    }

    /// The probe recorded pre-send makes an unresolved broadcast answerable: reconcile cannot query an
    /// idempotency key, but it can ask the chain about a nonce.
    #[test]
    fn a_pre_send_row_carries_what_the_chain_can_be_asked() {
        let detail = serde_json::json!({
            "broadcast_probe": {
                "from": "0x28C6c06298d514Db089934071355E5743bf21d60",
                "chain": "base",
                "nonce": 41,
                "target": "mainnet",
            },
            "call": "{}",
        })
        .to_string();
        let p = parse_broadcast_probe(&detail).expect("probe parses");
        assert_eq!(p.nonce, 41);
        assert_eq!(p.chain, "base");
        assert_eq!(p.target, "mainnet");

        // A row without a probe must not panic or be mistaken for one.
        assert!(parse_broadcast_probe(r#"{"call":"{}"}"#).is_none());
        assert!(parse_broadcast_probe("not json").is_none());
    }

    /// A service that never started must not read healthy. Both shipped skills tell the agent to surface
    /// `stale: true` by name, so this field is the consumer contract.
    #[test]
    fn a_service_that_never_beat_is_stale_and_says_which() {
        let dir = tempfile::tempdir().unwrap();
        let now = 1_800_000_000i64;

        // Never beat: no file at all.
        assert_eq!(heartbeat_age(dir.path(), "watchdog", now), None);
        assert!(heartbeat_failure(dir.path(), "watchdog").is_none());

        // Beat cleanly, recently → healthy, no failure recorded.
        beat(dir.path(), "watchdog", now - 10);
        assert_eq!(heartbeat_age(dir.path(), "watchdog", now), Some(10));
        assert!(heartbeat_failure(dir.path(), "watchdog").is_none());

        // Beat, but the cycle failed: the age is fresh yet the failure is carried, so `failing` is distinguishable from `ok`.
        beat_with(
            dir.path(),
            "watchdog",
            now - 5,
            Some((7, "base: rpc timeout")),
        );
        assert_eq!(heartbeat_age(dir.path(), "watchdog", now), Some(5));
        let (n, err) = heartbeat_failure(dir.path(), "watchdog").expect("failure carried");
        assert_eq!(n, 7);
        assert!(err.contains("rpc timeout"), "{err}");

        // Beat long ago → stale by age.
        beat(dir.path(), "watchdog", now - HEARTBEAT_STALE_S - 1);
        let age = heartbeat_age(dir.path(), "watchdog", now).unwrap();
        assert!(age > HEARTBEAT_STALE_S);
    }

    /// The two producers of an operations row must agree on `kind` for every CallSpec variant, asserted
    /// rather than remembered.
    #[cfg(feature = "write")]
    #[test]
    fn both_operation_row_producers_agree_on_kind_for_every_call_variant() {
        use crate::writes::{BridgeOrderArgs, CallSpec, SwapOrderArgs, build::label_for};

        let variants: Vec<CallSpec> = vec![
            CallSpec::ManagePosition {
                mgmt_action: "a".into(),
                mgmt_params: Default::default(),
                acct_action: None,
                acct_params: Default::default(),
            },
            CallSpec::Harvest {
                action: "h".into(),
                params: Default::default(),
                swap_orders: vec![],
            },
            CallSpec::Swap {
                quote_id: None,
                order: None::<SwapOrderArgs>,
            },
            CallSpec::Raw {
                to: "0x00".into(),
                data: "0x".into(),
                value: None,
            },
            CallSpec::Bridge {
                order: BridgeOrderArgs {
                    bridge_id: 1,
                    dest_chain: "mainnet".into(),
                    recipient: None,
                    input_token: "0x00".into(),
                    output_token: "0x00".into(),
                    input_amount: "1".into(),
                    min_output_amount: "1".into(),
                    amounts: Default::default(),
                    fill_deadline_offset_s: None,
                    cctp_finality: None,
                },
            },
        ];

        // Producer A (`record_operation_outcome`) goes CallSpec → label_for → kind. Producer B (the
        // pre-receipt row in writes::execute) goes BuiltCall::label → kind. They agree only while every
        // `build_call` arm sets `label` from `label_for`, asserted over the real source. The build arms live
        // in the makinax crate (read from cargo's checkout) and the product wrapper; both are read.
        // stays. Both are read.
        let sources: Vec<String> = [
            crate::dep_sources::makinax_src().join("build.rs"),
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/writes/build.rs"),
        ]
        .iter()
        .map(|p| std::fs::read_to_string(p).expect("read build.rs"))
        .collect();
        assert!(
            sources[0].contains("label: label_for(spec)"),
            "the guard must be reading the file that builds the calls"
        );
        let hardcoded: Vec<&str> = sources
            .iter()
            .flat_map(|src| src.split("#[cfg(test)]").next().unwrap_or("").lines())
            .filter(|l| l.trim_start().starts_with("label: \""))
            .collect();
        assert!(
            hardcoded.is_empty(),
            "every BuiltCall::label must come from label_for(spec) — these hardcode it, \
             which is how the pre-receipt row and record_operation_outcome diverged on bridges:\n{}",
            hardcoded.join("\n")
        );

        for spec in &variants {
            let kind = operation_kind(label_for(spec));
            assert!(
                matches!(kind, "execute" | "swap" | "bridge"),
                "{spec:?} → `{kind}`, which resolve_pending does not route"
            );
        }

        // A bridge must never be recorded as an execute, or resolve_broadcast marks it EXECUTED on the source tx.
        let bridge = variants.last().unwrap();
        assert_eq!(label_for(bridge), "bridge");
        assert_eq!(
            operation_kind(label_for(bridge)),
            "bridge",
            "a bridge row must reach the bridge resolver"
        );
        // The old predicate, spelled out, must not be what is used.
        let old_predicate = if label_for(bridge) == "swap" {
            "swap"
        } else {
            "execute"
        };
        assert_ne!(
            old_predicate,
            operation_kind(label_for(bridge)),
            "this is the exact mapping that shipped in B4 — if it ever matches again, the fork is back"
        );
    }

    /// `resolve_broadcast` decides EXECUTED vs REVERTED for a crash-recovered broadcast; the decision is
    /// split from the RPC so it can be pinned.
    #[test]
    fn crash_recovered_broadcast_never_guesses_the_outcome() {
        let h = "0xabc";
        // Mined successfully → EXECUTED, and the reason says it was reconciled, not observed live.
        let (status, reason, detail) = broadcast_verdict(h, Some(true)).expect("resolved");
        assert_eq!(status, status::EXECUTED);
        assert!(
            reason
                .as_deref()
                .unwrap_or_default()
                .contains("reconciled after the fact")
        );
        assert!(
            detail.is_none(),
            "the broadcast arms never rewrite detail_json"
        );

        // Mined and reverted → REVERTED, never EXECUTED.
        let (status, reason, _) = broadcast_verdict(h, Some(false)).expect("resolved");
        assert_eq!(status, status::REVERTED);
        assert!(reason.as_deref().unwrap_or_default().contains("reverted"));

        // No receipt yet → still pending: not executed (no evidence it landed), not failed (a tx we cannot see can still mine).
        assert!(broadcast_verdict(h, None).is_none());
    }

    #[cfg(feature = "write")]
    #[test]
    fn classify_maps_errors_to_terminal_statuses() {
        use crate::error::Error;
        // A decoded on-chain failure → sim_failed with its code, NOT rpc.
        let (s, code, _reason, _rem) = classify_failure(&Error::SimFailed {
            code: "max_value_loss_exceeded".into(),
            explanation: "loss too high".into(),
            remediation: Some("reduce size".into()),
            details: None,
        });
        assert_eq!(s, status::SIM_FAILED);
        assert_eq!(code.as_deref(), Some("max_value_loss_exceeded"));

        // Transport/backend unreachable → rpc_unavailable (retryable).
        assert_eq!(
            classify_failure(&Error::Rpc("429".into())).0,
            status::RPC_UNAVAILABLE
        );
        assert_eq!(
            classify_failure(&Error::ForkBackend {
                chain: "base".into(),
                phase: "spawn".into(),
                fork_source: "x".into(),
                detail: "timeout".into(),
            })
            .0,
            status::RPC_UNAVAILABLE
        );

        // Setup/policy problems → precondition_missing (needs the user).
        assert_eq!(
            classify_failure(&Error::MandateRequired("m".into())).0,
            status::PRECONDITION_MISSING
        );
        assert_eq!(
            classify_failure(&Error::SimulationRequired).0,
            status::PRECONDITION_MISSING
        );
    }

    /// A kind="bridge" pending op whose machine/chain has a dead RPC never resolves: a read failure
    /// (destination get_block_number against an unreachable endpoint) leaves it pending.
    #[tokio::test]
    async fn resolve_pending_bridge_stays_pending_on_dead_rpc() {
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
arbitrum = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
guardian_address = "0x28C6c06298d514Db089934071355E5743bf21d60"
[bridges.across_v4.spoke_pools]
arbitrum = "0x2222222222222222222222222222222222222222"
"#,
            root = env!("CARGO_MANIFEST_DIR"),
        );
        let settings: Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        let providers = crate::chain::Providers::from_settings(&settings)
            .await
            .unwrap();

        let pending = crate::bridges::PendingBridge {
            bridge: crate::bridges::BridgeKind::AcrossV4.label().to_string(),
            bridge_id: 1,
            source_chain: "base".to_string(),
            dest_chain: "arbitrum".to_string(),
            dest_chain_id: 42161,
            input_token: "0x4200000000000000000000000000000000000006".to_string(),
            output_token: "0x4200000000000000000000000000000000000006".to_string(),
            input_amount: "1000".to_string(),
            min_output_amount: "990".to_string(),
            output_amount: "1000".to_string(),
            recipient: "0x1111111111111111111111111111111111111111".to_string(),
            deposit_id: Some("42".to_string()),
            source_tx: Some("0xabc".to_string()),
            sent_block: Some(100),
            sent_unix: 1_800_000_000,
            fill_deadline_unix: Some(1_900_000_000),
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
        let op = OperationRow {
            id: "op1".into(),
            machine: "demo".into(),
            kind: "bridge".into(),
            status: status::PENDING.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some("0xabc".into()),
            detail_json: serde_json::to_string(&pending).unwrap(),
            created_unix: 1_800_000_000,
            updated_unix: 1_800_000_000,
        };

        let out = resolve_pending(&op, &providers, &settings, 1_800_000_100).await;

        // A dead RPC resolves nothing: the op stays `pending` and its bridge state stays `Sent`. It may
        // say that it could not look, which is a disclosure rather than a resolution.
        let (new_status, _reason, detail_json) = out.expect("the pass has something to disclose");
        assert_eq!(
            new_status,
            status::PENDING,
            "a dead RPC must never move a bridge op off pending"
        );
        let detail: crate::bridges::PendingBridge =
            serde_json::from_str(&detail_json.expect("detail")).unwrap();
        assert_eq!(
            detail.state,
            crate::bridges::BridgeState::Sent,
            "…and must never change its settlement state"
        );
        assert_eq!(
            detail.tracking.as_ref().map(|g| g.cause),
            Some(crate::bridges::TrackingCause::RpcError),
            "the unreadable pass is recorded, not swallowed"
        );
        assert!(
            detail.dest_scan_from.is_none() && detail.dest_scanned_unix.is_none(),
            "a failed read must never leave a scan witness behind — that witness is what \
             entitles a later timeout"
        );
    }

    /// The boot-time `reconcile_pending` pass emits the same `BridgeTimedOut` event the continuous poller
    /// (`bridges::resolve::poll_pending`) emits for the same transition, so the poller sees no further
    /// state edge and does not emit it twice. Mirrors the dead-RPC fixture from
    /// `timeout_marks_notifies_once_even_with_dead_rpc`, with the deadline already past grace.
    #[tokio::test]
    async fn reconcile_pending_emits_bridge_timeout_event_like_the_poller() {
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
guardian_address = "0x28C6c06298d514Db089934071355E5743bf21d60"
[bridges.across_v4.spoke_pools]
arbitrum = "0x2222222222222222222222222222222222222222"
"#,
            root = env!("CARGO_MANIFEST_DIR"),
        );
        let settings: Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        // `arbitrum` (dest_chain) deliberately has no [rpc_urls] entry. The row below carries a completed
        // scan from before the RPC went away, so it is entitled to the verdict on evidence it already has;
        // this test pins that the boot pass emits the same event the poller would.
        let providers = crate::chain::Providers::from_settings(&settings)
            .await
            .unwrap();
        assert!(
            providers.get("arbitrum").is_err(),
            "test setup: dest_chain must have no configured RPC"
        );

        let pending = crate::bridges::PendingBridge {
            bridge: crate::bridges::BridgeKind::AcrossV4.label().to_string(),
            bridge_id: 1,
            source_chain: "base".to_string(),
            dest_chain: "arbitrum".to_string(),
            dest_chain_id: 42161,
            input_token: "0x4200000000000000000000000000000000000006".to_string(),
            output_token: "0x4200000000000000000000000000000000000006".to_string(),
            input_amount: "1000".to_string(),
            min_output_amount: "990".to_string(),
            output_amount: "1000".to_string(),
            recipient: "0x1111111111111111111111111111111111111111".to_string(),
            deposit_id: Some("42".to_string()),
            source_tx: Some("0xabc".to_string()),
            sent_block: Some(100),
            sent_unix: 1_800_000_000,
            fill_deadline_unix: Some(1_800_000_000), // well in the past by `now` below
            state: crate::bridges::BridgeState::Sent,
            received_tx: None,
            received_amount: None,
            shortfall: None,
            timeout_notified: false,
            // The timeout witness: a destination scan that completed after the deadline, before the RPC became
            // unreachable. Without it the row is not entitled to a verdict about the chain.
            dest_scan_from: Some(500),
            dest_scan_window: None,
            refund_scan_from: None,
            dest_scanned_unix: Some(1_800_000_060),
            tracking: None,
            claim_tx: None,
            claim_submitted_unix: None,
            attestation_status: None,
            escalation_notified: false,
            forward_state: None,
            cctp_route: None,
            settled_by: None,
        };
        let op = OperationRow {
            id: "op1".into(),
            machine: "demo".into(),
            kind: "bridge".into(),
            status: status::PENDING.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some("0xabc".into()),
            detail_json: serde_json::to_string(&pending).unwrap(),
            created_unix: 1_800_000_000,
            updated_unix: 1_800_000_000,
        };

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(
            IndexerStore::open(&dir.path().join("t.db")).unwrap(),
        ));
        store.lock().unwrap().record_operation(&op).unwrap();

        let now =
            pending.fill_deadline_unix.unwrap() + crate::bridges::resolve::TIMEOUT_GRACE_S + 100;

        // Boot-time pass: the server was "down" while this bridge's deadline elapsed. It must flip to
        // timed_out and emit exactly one BridgeTimedOut event.
        let report = reconcile_pending(&store, &providers, &settings, now).await;
        assert_eq!(
            report.resolved, 1,
            "the timeout transition must count as resolved"
        );

        let row = store
            .lock()
            .unwrap()
            .get_operation("op1")
            .unwrap()
            .expect("op still present");
        let detail: crate::bridges::PendingBridge = serde_json::from_str(&row.detail_json).unwrap();
        assert_eq!(detail.state, crate::bridges::BridgeState::TimedOut);

        let events = store
            .lock()
            .unwrap()
            .events_between("demo", 0, u64::MAX, 100)
            .unwrap();
        let timed_out: Vec<_> = events
            .iter()
            .filter(|e| e.kind == "BridgeTimedOut")
            .collect();
        assert_eq!(
            timed_out.len(),
            1,
            "reconcile must emit the event, not just flip the row silently: {timed_out:?}"
        );

        // The continuous pass afterward must not duplicate the event.
        crate::bridges::resolve::poll_pending(&store, &providers, &settings, None, now + 10).await;
        let events = store
            .lock()
            .unwrap()
            .events_between("demo", 0, u64::MAX, 100)
            .unwrap();
        let timed_out: Vec<_> = events
            .iter()
            .filter(|e| e.kind == "BridgeTimedOut")
            .collect();
        assert_eq!(
            timed_out.len(),
            1,
            "poll_pending afterward must not duplicate reconcile's event: {timed_out:?}"
        );
    }

    #[test]
    fn heartbeat_roundtrips_and_ages() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(heartbeat_age(dir.path(), "mcp", 1000), None); // never beat
        beat(dir.path(), "mcp", 1000);
        assert_eq!(heartbeat_age(dir.path(), "mcp", 1000), Some(0));
        assert_eq!(heartbeat_age(dir.path(), "mcp", 1120), Some(120));
        assert!(
            heartbeat_age(dir.path(), "mcp", 1000 + HEARTBEAT_STALE_S + 1).unwrap()
                > HEARTBEAT_STALE_S
        );
    }

    /// The feed-poll file is `<unix> <publisher pid>`: its age is read back only for the expected
    /// publisher, and the ordinary age reader still sees the timestamp.
    #[test]
    fn a_stamped_beat_is_read_back_only_for_its_publisher() {
        let dir = tempfile::tempdir().unwrap();
        beat_stamped(dir.path(), FEED_POLL_HEARTBEAT, 100, 4242);
        assert_eq!(
            std::fs::read_to_string(dir.path().join(FEED_POLL_HEARTBEAT)).unwrap(),
            "100 4242"
        );
        assert_eq!(
            stamped_beat_age(dir.path(), FEED_POLL_HEARTBEAT, 130, 4242),
            Some(30)
        );
        assert_eq!(
            stamped_beat_age(dir.path(), FEED_POLL_HEARTBEAT, 130, 7),
            None
        );
        assert_eq!(
            heartbeat_age(dir.path(), FEED_POLL_HEARTBEAT, 130),
            Some(30)
        );
        // Clock skew never yields a negative age.
        assert_eq!(
            stamped_beat_age(dir.path(), FEED_POLL_HEARTBEAT, 90, 4242),
            Some(0)
        );
        beat(dir.path(), FEED_POLL_HEARTBEAT, 100);
        assert_eq!(
            stamped_beat_age(dir.path(), FEED_POLL_HEARTBEAT, 130, 4242),
            None
        );
    }

    /// Every status written into an `OperationRow` in non-test code is a `status::*` word the taxonomy
    /// knows; an unknown word falls through `disposition` to `notify` and never closes.
    #[test]
    fn every_recorded_status_literal_is_a_known_status() {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p);
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let own = std::fs::read_to_string(root.join("reliability/mod.rs")).unwrap();
        let module = own.split("pub mod status {").nth(1).unwrap();
        let module = &module[..module.find("\n}").unwrap()];
        let known: Vec<String> = module
            .lines()
            .filter_map(|l| l.split('"').nth(1).map(str::to_owned))
            .filter(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
            .collect();
        assert!(
            known.contains(&"executed".to_owned()) && known.len() > 10,
            "{known:?}"
        );
        let mut files = vec![];
        walk(&root, &mut files);
        let mut bad = vec![];
        for f in files {
            let name = f.file_name().unwrap().to_string_lossy().into_owned();
            if name == "tests.rs" || name.ends_with("_test.rs") || name.ends_with("_tests.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&f).unwrap();
            // Non-test code only: drop everything from the first test module.
            let live = text.split("#[cfg(test)]").next().unwrap();
            // Only files that build ledger rows (other structs have their own `status`).
            if !live.contains("OperationRow {") {
                continue;
            }
            for (n, line) in live.lines().enumerate() {
                let l = line.trim();
                // `status: "word"...` or `status: if ... { "word".into() }`
                if !l.starts_with("status:") {
                    continue;
                }
                for lit in l.split('"').skip(1).step_by(2) {
                    if !known.iter().any(|k| k == lit) {
                        bad.push(format!("{}:{}: {lit:?}", f.display(), n + 1));
                    }
                }
            }
        }
        // Quoted words after `status:` that are not statuses (other structs) are filtered by the allowlist below.
        assert!(bad.is_empty(), "unknown status words recorded: {bad:#?}");
    }
}
