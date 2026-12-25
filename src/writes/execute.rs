//! Execution: the only path that signs. No transaction is signed without a fresh simulation receipt for the exact same tx params.
//! Idempotent (caller-supplied key), audited (signature request logged before signing), event-decoded, ledgered, and followed by an immediate portfolio refresh.

use std::sync::{Arc, Mutex};

use alloy::{
    network::{EthereumWallet, TransactionBuilder},
    primitives::{Address, TxKind, U256, hex, keccak256},
    providers::{Provider, ProviderBuilder},
    rpc::types::TransactionRequest,
};
use serde::{Deserialize, Serialize};

use crate::{
    broadcast_outcome::{BroadcastOutcome, exec_status},
    chain::module::IMakinaXModule,
    error::{Error, Result},
    indexer::{ExecutionRow, IndexerStore},
    instructions::InstructionLibrary,
    policy::registry::MandateRegistry,
    reliability::{first_send, instead_of},
    safety::audit_log::{AuditLog, AuditOutcome},
    settings::{MachineConfig, Settings},
    writes::{
        build::{BuiltCall, call_key},
        fork::ForkManager,
        receipts::SimReceiptStore,
        send_gate::spawn_guarded_send,
        take_number,
        taxonomy::{DecodedError, decode_revert},
    },
};

/// Mainnet-execution authorization. Mainnet writes are authorized by a non-dev signer and an active owner-signed mandate, plus a soft runtime pause. This is defense-in-depth at the one place that signs; the real boundaries are on-chain (the module's merkle-whitelisted instructions) and the signed mandate. Each failing condition returns its own actionable refusal.
pub fn authorize_mainnet(
    non_dev_signer: bool,
    mandate_active: bool,
    paused: bool,
    machine: &str,
) -> Result<()> {
    if !non_dev_signer {
        return Err(Error::MainnetDevSigner);
    }
    if !mandate_active {
        return Err(Error::MainnetMandateRequired(machine.to_string()));
    }
    if paused {
        return Err(Error::ExecutionPaused);
    }
    Ok(())
}

/// The refusals `execute_action` makes on facts already known when a simulation is made, outside the policy block and the setup checks. One set of predicates: execute refuses on them and `ready_to_execute` reports them, so the two cannot drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecuteBlocker {
    /// A live action with a test signing key (`authorize_mainnet`).
    DevSigner,
    /// Actions are paused (`authorize_mainnet`).
    Paused,
    /// Whether actions are paused could not be read (execute refuses too).
    PauseUnknown,
    /// A practice endpoint is configured for this chain.
    DevEndpoint,
    /// This chain's practice copy took a practice run.
    DevContaminatedFork,
    /// A raw send to a bridge Orbit cannot track (`preflight::gate`).
    UnsupportedBridge,
    /// The subscription price quote behind this approval has lapsed.
    SubscriptionQuoteExpired,
    /// The subscription price quote behind this approval has changed.
    SubscriptionQuoteChanged,
    /// The approval does not match a confirmed price quote.
    SubscriptionNotConfirmed,
    /// The approval could not be matched to a signed subscription action (execute refuses it too).
    SubscriptionUnmatched,
    /// The network connection isn't confirmed against Orbit's reference connections yet (execute refuses it too); `send_gate` on the policy block says when Orbit checks again.
    ConnectionUnconfirmed,
    /// The connection disagreed with the references; live actions on this network are paused (execute refuses it too).
    ConnectionPaused,
    /// The agent wallet can't pay this action's gas at the fee its send would sign with (execute refuses it too, before sending).
    OperatorGasShort,
}

impl ExecuteBlocker {
    /// The plain next step `ready_to_execute: false` comes with.
    pub fn next(self) -> &'static str {
        match self {
            Self::DevSigner => {
                "Live actions need your own signing key, and Orbit is using a test key, so nothing will be sent. Set up your signing key, then simulate again."
            }
            Self::Paused => {
                "Actions are paused, so nothing will be sent. Resume actions, then simulate again."
            }
            Self::PauseUnknown => {
                "Orbit could not check whether actions are paused, so nothing will be sent. Simulate again."
            }
            Self::DevEndpoint => {
                "A practice network is set up for this chain, so live actions are refused. Remove it from the settings, then simulate again."
            }
            Self::DevContaminatedFork => {
                "A practice run used this chain's test copy, so live actions are refused until Orbit restarts. Restart Orbit, then simulate again."
            }
            Self::UnsupportedBridge => {
                "Orbit cannot track this bridge route yet, so nothing will be sent. Use a supported bridge route instead."
            }
            Self::SubscriptionQuoteExpired => {
                "The price quote for this subscription approval has expired, so nothing will be sent. Present a fresh quote for the owner to confirm, then simulate again."
            }
            Self::SubscriptionQuoteChanged => {
                "The price quote for this subscription approval has changed, so nothing will be sent. Present a fresh quote for the owner to confirm, then simulate again."
            }
            Self::SubscriptionNotConfirmed => {
                "This subscription approval does not match a price quote the owner confirmed, so nothing will be sent. Present the quote for the owner to confirm, then simulate again."
            }
            Self::SubscriptionUnmatched => {
                "Orbit could not match this to a signed subscription action, so nothing will be sent."
            }
            Self::ConnectionUnconfirmed => {
                "Orbit couldn't confirm your network connection against its reference connections yet, so nothing will be sent now. See `policy.send_gate` for when it checks again, then simulate again."
            }
            Self::ConnectionPaused => {
                "Your network connection disagreed with Orbit's reference connections, so live actions on this network are paused. See `policy.send_gate`."
            }
            Self::OperatorGasShort => {
                "The agent wallet doesn't have enough gas on this network to send this, so nothing will be sent. See `policy.operator_gas`; get_gas_top_up says whether the Safe can refill it, and prepare_gas_route can bring gas from another network. Then simulate again."
            }
        }
    }
}

/// Orbit's own soft pause stops new risk, never an exit. A declared exit with evidence it reduces something (`PolicyDraft::declared_exit_evidenced`) passes it; anything else waits.
/// The on-chain guardian pause and the module's own checks still bind.
pub fn pause_binds(paused: bool, declared_exit_evidenced: bool) -> bool {
    paused && !declared_exit_evidenced
}

/// Whether signed limits are in force for this call at the mainnet gate. A governing mandate is; on a mixed fleet the signed rules (`pipeline::mixed_exit_rules`) apply only to a call the policy classified as an exit (`pipeline::mixed_fleet_permits`). No classification (no policy ran) is not an exit.
pub(crate) fn mandate_in_force(
    governing: bool,
    mixed_rules: bool,
    classification: Option<&str>,
) -> bool {
    governing || (mixed_rules && classification.is_some_and(crate::pipeline::mixed_fleet_permits))
}

/// The live-action half of `authorize_mainnet`, minus the mandate (the
/// policy block reports that). Built on `authorize_mainnet` itself. `paused`
/// is the read execute makes; a failed read refuses there too.
pub fn mainnet_blocker(
    non_dev_signer: bool,
    paused: std::result::Result<bool, ()>,
) -> Option<ExecuteBlocker> {
    let Ok(paused) = paused else {
        // Execute refuses on a failed read too; its signer check comes first.
        return Some(if non_dev_signer {
            ExecuteBlocker::PauseUnknown
        } else {
            ExecuteBlocker::DevSigner
        });
    };
    match authorize_mainnet(non_dev_signer, true, paused, "") {
        Ok(()) => None,
        Err(Error::MainnetDevSigner) => Some(ExecuteBlocker::DevSigner),
        Err(Error::ExecutionPaused) => Some(ExecuteBlocker::Paused),
        Err(_) => Some(ExecuteBlocker::PauseUnknown),
    }
}

/// A live action on a chain whose facts sims would read practice state: a configured practice endpoint, or a practice copy that took practice runs. The same test at simulate, at the pipeline's pre-sim guard and at signing.
pub fn dev_contamination(dev_endpoint: bool, dev_writes: u32) -> Option<ExecuteBlocker> {
    if dev_endpoint {
        Some(ExecuteBlocker::DevEndpoint)
    } else if dev_writes > 0 {
        Some(ExecuteBlocker::DevContaminatedFork)
    } else {
        None
    }
}

/// The subscription consent rule, read by `execute_action` and by the simulate-time readiness check alike. `Ok(None)` when this call is not a subscription approval; otherwise the confirmed quote it rests on (`None` inside for a revocation, which never authorizes a charge).
pub(crate) fn subscription_consent_for(
    lib: &InstructionLibrary,
    built: &BuiltCall,
    machine: &str,
    cfg: &MachineConfig,
    provenance: &crate::packages::provenance::MachineProvenance,
    state: &std::path::Path,
    now: i64,
) -> std::result::Result<Option<crate::onboard::subscription_consent::Reference>, ConsentFault> {
    use crate::onboard::subscription_consent as consent;
    let action =
        consent::approval_action(lib, built, cfg, provenance).map_err(ConsentFault::Unmatched)?;
    let Some(action) = action else {
        return Ok(None);
    };
    let payer = subscription_payer(machine, cfg).map_err(|e| ConsentFault::Other(e.to_string()))?;
    consent::approval_reference(state, &payer, action, now).map_err(|m| {
        if m == consent::QUOTE_EXPIRED {
            ConsentFault::Expired
        } else if m == consent::QUOTE_CHANGED {
            ConsentFault::Changed
        } else {
            ConsentFault::Other(m)
        }
    })
}

/// Why a subscription approval is not covered by a confirmed quote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConsentFault {
    Unmatched(String),
    Expired,
    Changed,
    Other(String),
}

impl ConsentFault {
    pub(crate) fn blocker(&self) -> ExecuteBlocker {
        match self {
            Self::Unmatched(_) => ExecuteBlocker::SubscriptionUnmatched,
            Self::Expired => ExecuteBlocker::SubscriptionQuoteExpired,
            Self::Changed => ExecuteBlocker::SubscriptionQuoteChanged,
            Self::Other(_) => ExecuteBlocker::SubscriptionNotConfirmed,
        }
    }
    pub(crate) fn message(self) -> String {
        match self {
            Self::Unmatched(m) | Self::Other(m) => m,
            Self::Expired => crate::onboard::subscription_consent::QUOTE_EXPIRED.into(),
            Self::Changed => crate::onboard::subscription_consent::QUOTE_CHANGED.into(),
        }
    }
}

pub(crate) fn subscription_payer(
    machine: &str,
    cfg: &MachineConfig,
) -> Result<crate::onboard::subscription_consent::Payer> {
    Ok(crate::onboard::subscription_consent::Payer {
        safe: machine.into(),
        chain: cfg.chain.clone(),
        chain_id: subscription_chain_id(&cfg.chain)?,
        safe_address: cfg.safe,
        module_address: cfg.module,
    })
}

fn subscription_chain_id(chain: &str) -> Result<u64> {
    crate::chain::chain_id_for(chain).ok_or_else(|| {
        Error::Config(format!(
            "Subscription payer chain identity is unavailable for `{chain}`"
        ))
    })
}

/// Where a stored result records the request its key was first used for.
pub(crate) const REQUEST_DIGEST_KEY: &str = "request_digest";

/// Whether this idempotency key may have a transaction in flight.
///
/// The `operations` ledger row is written before the send (probe, no hash) and updated the instant `send_transaction` returns a hash, both before the receipt wait and thus before the `executions` row the step-1 dedupe reads. A same-key retry in that window would otherwise sign a second transaction at nonce+1.
///
/// Blocking states:
/// - a row with a `tx_hash`: a broadcast definitely went out;
/// - a hash-less `SEND_UNCONFIRMED` row: the outcome is unknown (the sender died mid-send or got no usable response), so a retry refuses until reconcile's two-read nonce probe confirms `never_broadcast` and moves the row to a terminal status;
/// - a hash-less `MANUAL_CHECK_REQUIRED` row: the nonce was consumed by a transaction nobody identified, so a retry stays refused until a person resolves it;
/// - a hash-less `PENDING` row with its saved slot: reconcile's confirmation window between the first unconsumed read and `never_broadcast`;
/// - a `CANCELLED` row: the user said no to that very send;
/// - a hash-less `EXECUTED_ATTESTED` row: a person confirmed it went through, and no `executions` row exists for the step-1 dedupe to find.
pub(crate) fn already_broadcast(
    store: &Arc<Mutex<IndexerStore>>,
    key: &str,
) -> Result<Option<(Option<String>, String)>> {
    Ok(store
        .lock()
        .unwrap()
        .get_operation(key)?
        .filter(crate::reliability::may_have_been_sent)
        .map(|op| (op.tx_hash, op.status)))
}

/// [`already_broadcast`], and also a signed send that was given up while the network may still take
/// it. A retry of the key may run then, but nobody may say that nothing was sent.
pub(crate) fn may_be_out(
    store: &Arc<Mutex<IndexerStore>>,
    key: &str,
) -> Result<Option<(Option<String>, String)>> {
    Ok(store
        .lock()
        .unwrap()
        .get_operation(key)?
        .filter(|op| {
            crate::reliability::may_have_been_sent(op)
                || crate::reliability::first_send::of(op).is_some()
        })
        .map(|op| (op.tx_hash, op.status)))
}

/// Writes the row a send leaves before it goes out, unless the key's row says by now that a send
/// went out or may have: then that row stays as it is and is returned. Looked at and written in one
/// step, since the watch or a person can write to it while the send is being prepared.
fn write_presend_row(
    store: &Arc<Mutex<IndexerStore>>,
    presend_row: &crate::indexer::store::OperationRow,
) -> Result<Option<(Option<String>, String)>> {
    store.lock().unwrap().atomically(|s| {
        if let Some(op) = s
            .get_operation(&presend_row.id)?
            .filter(crate::reliability::may_have_been_sent)
        {
            return Ok(Some((op.tx_hash, op.status)));
        }
        s.record_operation(presend_row)?;
        Ok(None)
    })
}

/// The refusal a retry gets when a broadcast may be in flight under its key.
pub(crate) fn in_flight_refusal(key: &str, tx: Option<&str>, status: &str) -> Error {
    if status == crate::reliability::status::CANCELLED {
        return Error::Config(format!(
            "The action under idempotency key `{key}` was cancelled with the user's approval, so \
             nothing was sent. If they want it after all, read the position first and prepare it \
             again with a fresh idempotency key."
        ));
    }
    if tx.is_none() && status == crate::reliability::status::EXECUTED_ATTESTED {
        return Error::Rpc(format!(
            "a send under idempotency key `{key}` was confirmed by a person as having gone \
             through — NOT re-sending. To send a genuinely new action, use a fresh idempotency \
             key — the server never re-sends under the same one."
        ));
    }
    if let Some(tx) = tx.filter(|_| status == crate::reliability::status::EXECUTED) {
        return Error::Config(format!(
            "The action under idempotency key `{key}` is done: it went through (tx {tx}). Nothing \
             was sent again. If the user wants the same thing once more, prepare it again with a \
             fresh idempotency key."
        ));
    }
    match tx {
        Some(tx) => Error::Rpc(format!(
            "a transaction was already broadcast under idempotency key `{key}` (tx {tx}, status \
             `{status}`) and has not been reconciled — NOT re-broadcasting. It reconciles \
             automatically; check `list_incomplete_operations`. To send a genuinely new action, \
             use a fresh idempotency key — the server never re-sends under the same one."
        )),
        // The outcome is unknown: coded like the send sites (broadcast_unknown, retry false), so a same-key retry is never read as a flaky RPC.
        None => Error::BroadcastUnknown(format!(
            "a send under idempotency key `{key}` has an UNRESOLVED outcome (status `{status}`, \
             no hash learned — the node may have accepted it). A retry now could broadcast a \
             SECOND transaction beside it, so it is refused. Check `list_incomplete_operations`: \
             it says whether Orbit is still checking or what to do next."
        )),
    }
}

/// [`in_flight_refusal`], or what the row says when an earlier transfer used the action's number: that one is mined, and only its block isn't final yet.
fn refused_in_flight(
    store: &Arc<Mutex<IndexerStore>>,
    key: &str,
    tx: Option<String>,
    status: &str,
) -> Error {
    let row = store.lock().unwrap().get_operation(key).ok().flatten();
    match row.as_ref().and_then(instead_of::too_early) {
        Some(text) => Error::Config(text),
        None => in_flight_refusal(key, tx.as_deref(), status),
    }
}

/// Re-exported from `makinax::ext::ExecTarget` (same serde shape, `JsonSchema` and `label()`).
pub use makinax::ext::ExecTarget;

pub struct ExecuteArgsCore {
    pub sim_receipt: String,
    pub idempotency_key: String,
    /// "agent" | "human"
    pub initiator: String,
    pub target: ExecTarget,
}

impl ExecuteArgsCore {
    /// The same action under a new receipt of the same call. What it does goes along, so a question
    /// about cancelling it can still say it.
    pub(crate) fn with_receipt(&self, receipt: &str) -> Self {
        super::sent_words::carry(&self.sim_receipt, receipt);
        Self {
            sim_receipt: receipt.into(),
            idempotency_key: self.idempotency_key.clone(),
            initiator: self.initiator.clone(),
            target: self.target,
        }
    }
}

/// What an agent does with a send whose outcome isn't known yet. A same-key retry is caught as the original; a new key is a second send on the next nonce, which can run the action twice.
pub const UNCERTAIN_NEXT: &str = "Don't send this again under a new idempotency_key: if the first send lands, the action runs twice. Retry with the SAME idempotency_key, or check list_incomplete_operations for this operation.";

/// The second send of an action isn't on the chain: the first may have gone through in its place.
const RESENT_NOT_SEEN: &str = "This action was sent twice at the same nonce, so only one of the two can go through. Orbit doesn't see this one on the network: the first may have gone through instead. Orbit keeps checking. Do NOT run it again under a new idempotency key; list_incomplete_operations says when there is something to check.";

/// A send that failed without a usable answer, typed so the agent is told never to resend it under a new key.
pub(crate) fn send_outcome_unknown(transport: &str) -> Error {
    Error::BroadcastUnknown(format!(
        "send_transaction: {transport} — the broadcast outcome is UNKNOWN, not failed; \
         the operation is recorded `send_unconfirmed` and reconcile resolves \
         it by nonce probe"
    ))
}

/// A `pending` or `unknown_broadcast` execute answer carries [`UNCERTAIN_NEXT`] as `next`.
pub fn add_uncertain_next(value: &mut serde_json::Value) {
    let uncertain = matches!(
        value.get("status").and_then(serde_json::Value::as_str),
        Some("pending" | "unknown_broadcast")
    );
    if uncertain && let Some(map) = value.as_object_mut() {
        map.insert("next".into(), serde_json::json!(UNCERTAIN_NEXT));
    }
}

/// An execute whose swap was re-quoted at execute says so at the top level, beside `notes.requote`: `requoted: true`, and `min_out_changed` when both floors are known (the stored quote's floor `previous`, as returned by get_swap_quote, and the fresh quote's floor `fresh`, which the swap was sent with).
///
/// The `approval_requote` branch reads the owner-approval path's note shape, which execute_action does not currently produce.
pub fn flag_requote(value: &mut serde_json::Value) {
    let Some(note) = value.pointer("/notes/requote") else {
        return;
    };
    let (before, after) = if note["auto_requoted"] == true {
        (
            note.pointer("/previous/min_out"),
            note.pointer("/fresh/min_out"),
        )
    } else if note["approval_requote"] == true {
        (note.get("approved_min_out"), note.get("effective_min_out"))
    } else {
        (None, None)
    };
    let changed = match (before, after) {
        (Some(a), Some(b)) => serde_json::Value::Bool(a != b),
        _ => serde_json::Value::Null,
    };
    if let Some(map) = value.as_object_mut() {
        map.insert("requoted".into(), serde_json::Value::Bool(true));
        map.insert("min_out_changed".into(), changed);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionResult {
    /// Phase-level wall-clock for this execution. Present on the
    /// live path; `None` on a replayed duplicate, which did no work to time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timings: Option<serde_json::Value>,
    pub idempotency_key: String,
    /// True when this call returned a previously stored result.
    pub duplicate: bool,
    /// The `exec_status` vocabulary: `success` | `reverted` | `pending` |
    /// `unknown_broadcast` | `dropped`.
    ///
    /// `dropped` is reserved for a transaction the chain was ASKED
    /// about and does not have. An outcome we could not establish is
    /// `unknown_broadcast` and asserts nothing.
    pub status: String,
    pub tx_hash: Option<String>,
    pub gas_used: Option<u64>,
    pub block: Option<u64>,
    pub decoded_events: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<DecodedError>,
    /// Pipeline notes surfaced with the result (e.g. the auto-re-quote or
    /// approval-time re-quote record) — never silent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<serde_json::Value>,
    /// The gas budget this transaction was SIGNED with, and where the
    /// number came from — `limit`, `limit_source`, the preflight's budget, the
    /// live estimate, and any divergence between the two.
    ///
    /// Surfaced rather than logged because it is the externally checkable form of
    /// the context-equivalence property: a reader can see that the broadcast
    /// spent what the preflight proved, instead of taking it on faith.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gas: Option<serde_json::Value>,
    /// R28-09: present on a HyperCore order's success. `execution` is
    /// "enqueued": the receipt proves the transaction, never a fill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_order: Option<serde_json::Value>,
    /// R28-10: present on a HyperCore transfer's success. A withdraw is
    /// "evm_confirmed_core_pending" until a Core read says otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_transfer: Option<serde_json::Value>,
}

/// An RPC client whose every request carries Orbit's process-wide 30s deadline (`chain::provider::http_client`). `connect_http` builds a default reqwest client with no request timeout, which would leave a hung endpoint as an unbounded unknown-broadcast window. Falls back to the default client only if the builder fails.
fn timed_rpc_client(url: reqwest::Url) -> alloy::rpc::client::RpcClient {
    let http = crate::chain::provider::http_client()
        .map(|c| crate::chain::pacing::PacedHttp::new(c, url.clone()))
        .unwrap_or_else(|_| crate::chain::pacing::PacedHttp::new(Default::default(), url));
    alloy::rpc::client::RpcClient::new(http, false)
}

/// Independent `eth_getTransactionReceipt`: `pending.get_receipt()` is the wait, not the sole Mined proof. Probes the primary, then failover URLs.
async fn confirm_receipt_by_hash(
    primary: &impl alloy::providers::Provider,
    failover: &[String],
    tx_hash: alloy::primitives::B256,
) -> Option<alloy::rpc::types::TransactionReceipt> {
    if let Ok(Some(r)) = primary.get_transaction_receipt(tx_hash).await {
        return Some(r);
    }
    for url in failover {
        let Ok(parsed) = url.parse() else { continue };
        let p = ProviderBuilder::new().connect_client(timed_rpc_client(parsed));
        if let Ok(Some(r)) = p.get_transaction_receipt(tx_hash).await {
            return Some(r);
        }
    }
    None
}

/// How the guarded sender failed: the error to return, and whether it was refused, by Orbit before
/// signing or by the network at admission. A signed send refused there may still arrive.
struct SendFailure {
    error: Error,
    refused: bool,
}

/// The operations-row reason code for an executor error that provably precedes signing, or `None` when the outcome is unknown. The hook runs before anything else (`HookRefused`), and an unusable endpoint fails before any request is built (`Config`). Every other error, a transport failure above all, may follow a node accepting the transaction.
fn not_sent_before_signing(e: &makinax::ext::Error) -> Option<&'static str> {
    match e {
        makinax::ext::Error::HookRefused(_) => Some("send_refused_by_hook"),
        makinax::ext::Error::Config(_) => Some("send_not_attempted"),
        _ => None,
    }
}

/// The node's definitive "insufficient funds" answer to a send, with the balance and the cost it quoted (`have X want Y`, or empty strings when it gave none). `None` for any other answer, which stays "outcome unknown". Only a JSON-RPC error response counts; a transport failure that merely mentions the words does not.
pub(crate) fn node_refused_for_funds(text: &str) -> Option<(String, String)> {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("error response") && !lower.contains("error code") {
        return None;
    }
    if !matches!(
        crate::writes::cancel::classify_reply(text),
        crate::writes::cancel::Reply::InsufficientFunds
    ) {
        return None;
    }
    let number_after = |tag: &str| {
        lower
            .split_once(tag)
            .map(|(_, rest)| {
                rest.trim_start()
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
            })
            .unwrap_or_default()
    };
    Some((number_after("have "), number_after("want ")))
}

/// A live send is signed for the Safe's own network: its chain id comes from the Safe's configured
/// network, never from what the connection reports (alloy's filler would otherwise ask the node).
/// A practice run goes to a test copy, which may carry an id of its own, and a network Orbit has
/// no id for has nothing to pin to: both are left to the filler, as before.
pub(crate) fn pin_chain_id(
    tx: TransactionRequest,
    chain: &str,
    target: ExecTarget,
) -> TransactionRequest {
    match (target, crate::chain::chain_id_for(chain)) {
        (ExecTarget::Mainnet, Some(chain_id)) => tx.with_chain_id(chain_id),
        _ => tx,
    }
}

/// `(balance, cost)` when the operator can't pay this send: its gas limit at the fee it signs with (a set legacy price, otherwise the EIP-1559 cap alloy's filler computes with the same estimator), plus its value. `None` when it can pay, or when the balance or fee couldn't be read: the node's own answer then decides ([`node_refused_for_funds`]).
pub(crate) async fn operator_gas_short<P: Provider>(
    provider: &P,
    operator: Address,
    tx: &TransactionRequest,
    limit: u64,
) -> Option<(U256, U256)> {
    let fee = match tx.gas_price.or(tx.max_fee_per_gas) {
        Some(fee) => fee,
        None => provider.estimate_eip1559_fees().await.ok()?.max_fee_per_gas,
    };
    let need = U256::from(limit)
        .saturating_mul(U256::from(fee))
        .saturating_add(tx.value.unwrap_or_default());
    let have = provider.get_balance(operator).await.ok()?;
    (have < need).then_some((have, need))
}

/// The error a caller gets for a send refused before signing.
fn not_sent_error(e: makinax::ext::Error) -> Error {
    match e {
        makinax::ext::Error::HookRefused(reason) => Error::from(makinax::ext::Error::HookRefused(
            format!("{reason}. NOTHING WAS SENT."),
        )),
        makinax::ext::Error::Config(m) => Error::Config(format!("{m}. NOTHING WAS SENT.")),
        makinax::ext::Error::Rpc(m) => Error::Rpc(format!("{m}. NOTHING WAS SENT.")),
        other => Error::from(other),
    }
}

/// Execute's locks, in the one order every Orbit path uses (see `crate::writes::fork::ForkTurns`): the in-process send lock, then the cross-process send gate, then (dev target only) the chain's fork turn. Owner fork sessions hold the send lock while they wait for the turn, so the fork turn is never taken first.
pub(crate) async fn acquire_send_locks(
    send_lock: &Arc<tokio::sync::Mutex<()>>,
    send_gate: &crate::writes::send_gate::SendGate,
    forks: &ForkManager,
    chain: &str,
    target: ExecTarget,
) -> Result<(
    tokio::sync::OwnedMutexGuard<()>,
    crate::writes::send_gate::SendGuard,
    Option<crate::writes::fork::ForkTurn>,
)> {
    let send = send_lock.clone().lock_owned().await;
    let gate = send_gate.lock().await?;
    let turn = match target {
        ExecTarget::Dev => Some(forks.exclusive(chain).await),
        ExecTarget::Mainnet => None,
    };
    Ok((send, gate, turn))
}

/// A live call through the module of a Safe that has none.
fn refuse_without_a_module(cfg: &MachineConfig, to: Address) -> Result<()> {
    if cfg.module.is_zero() && to.is_zero() {
        return Err(Error::Config(crate::portfolio::poller::NEVER_SET_UP.into()));
    }
    Ok(())
}

pub async fn execute(
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    built: &BuiltCall,
    core: &ExecuteArgsCore,
    wallet: &EthereumWallet,
    operator: Address,
    forks: &ForkManager,
    receipts: &SimReceiptStore,
    store: &Arc<Mutex<IndexerStore>>,
    audit: &AuditLog,
    settings: &Settings,
    policy_json: Option<String>,
    // This action is a declared exit with evidence it reduces something, so Orbit's soft pause does not hold it (`pause_binds`).
    declared_exit_evidenced: bool,
    // The policy's classification, when a policy ran.
    policy_classification: Option<&str>,
    mandates: &MandateRegistry,
    operating_mode: &str,
    send_lock: &Arc<tokio::sync::Mutex<()>>,
    // The cross-process half of the same window (see `send_gate`).
    send_gate: &crate::writes::send_gate::SendGate,
    // The pre-send hook the executor asks before signing: it admits only a call whose simulation receipt this execution consumed (step 3).
    orbit_hook: &Arc<crate::orbit_hook::OrbitHook>,
    // The budget the execute-time preflight actually mined with; `None` when the preflight could not produce one (Tenderly backend, failed fork estimate), then a fresh live estimate stands alone. Passed in rather than recomputed so the proven transaction and the signed one cannot diverge.
    gas_budget: Option<&crate::writes::gas::GasBudget>,
    subscription_provenance: &crate::packages::provenance::MachineProvenance,
    // Identity of the request this key is used for; stored in the same row insert, so no window exists where the row lacks it.
    request_digest: Option<&str>,
    // The simulated transaction only closes a HyperCore position, so a pause about position reads alone does not hold it.
    only_closes: bool,
) -> Result<ExecutionResult> {
    // 1. Idempotency: duplicate submission returns the original result.
    if let Some(row) = store.lock().unwrap().get_execution(&core.idempotency_key)? {
        let mut result: ExecutionResult = serde_json::from_str(&row.result_json).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("stored execution result corrupt: {}", e))
            ))
        })?;
        result.duplicate = true;
        return Ok(result);
    }
    // 1b. The `executions` row above is written only after the receipt wait, so it is absent for a broadcast still in flight. The `operations` ledger carries the hash from the moment of broadcast; check it too, or a deadline-cancelled first call is re-broadcast under the same key.
    // Early-out here for the common sequential retry; the authoritative check is under `send_lock` below, which also closes the concurrent window.
    if let Some((tx, status)) = already_broadcast(store, &core.idempotency_key)? {
        return Err(refused_in_flight(store, &core.idempotency_key, tx, &status));
    }

    // Existing-send recovery above does not request a new spend and remains available after quote expiry. Actual calldata and signed position provenance select the subscription gate; display summaries and labels are not authority.
    let subscription_action = crate::onboard::subscription_consent::approval_action(
        lib,
        built,
        cfg,
        subscription_provenance,
    )
    .map_err(Error::Config)?;
    let _subscription_guard = subscription_action
        .map(|_| crate::onboard::subscription_consent::lock(&settings.state_dir()))
        .transpose()?;
    // The same rule the simulate-time readiness check reads.
    let subscription_payment = subscription_consent_for(
        lib,
        built,
        machine,
        cfg,
        subscription_provenance,
        &settings.state_dir(),
        chrono::Utc::now().timestamp(),
    )
    .map_err(|f| Error::Config(f.message()))?;
    // A confirmed quote can be valid for 24 h, so the terms it pays are re-checked against the signed catalog's current terms before anything is signed. Fails closed when the catalog can't be read.
    if let Some(reference) = &subscription_payment {
        crate::heap_future::on_heap(|| {
            crate::onboard::subscription_terms::still_current(
                settings,
                reference,
                chrono::Utc::now().timestamp(),
            )
        })
        .await
        .map_err(Error::Config)?;
    }
    if crate::tools::subscription_checkout_tools::restricted(&core.idempotency_key)
        && subscription_action.is_none()
    {
        return Err(Error::Config(
            "Reviewed subscription operation cannot execute another action".into(),
        ));
    }
    crate::tools::subscription_checkout_tools::validate_dispatch(
        settings,
        machine,
        cfg,
        operator,
        lib,
        built,
        &core.idempotency_key,
    )
    .map_err(Error::Config)?;

    // A Safe with no module has nothing that could act for it: a call to the zero address would be mined and do nothing.
    if matches!(core.target, ExecTarget::Mainnet) {
        refuse_without_a_module(cfg, built.to)?;
    }

    // 2. Target gate: mainnet is authorized by a non-dev signer + an active owner-signed mandate, and gated by the soft runtime pause.
    let target_label = core.target.label();
    let url = match core.target {
        ExecTarget::Mainnet => {
            let non_dev = crate::chain::signer::is_non_dev_signer(&settings.signer);
            // The schema-aware resolution, the same one the simulate path answered allow from. On a mixed fleet the signed rules count only for a call the policy classified as an exit (checked here too, not only in `policy_for`).
            let mandate_active = mandate_in_force(
                crate::pipeline::governing_mandate_from(
                    mandates,
                    settings,
                    machine,
                    operating_mode,
                )
                .is_some(),
                crate::pipeline::mixed_exit_rules(mandates, settings, machine).is_some(),
                policy_classification,
            );
            let paused = pause_binds(
                store
                    .lock()
                    .unwrap()
                    .execution_paused(settings.mcp.execution_paused)?,
                declared_exit_evidenced,
            );
            // One dev execution marks this chain's warm fork as a stateful dev target for good (fork.rs skips anvil_reset from then on), and the warm fork is also the default execute-time facts-sim backend when [tenderly] is unconfigured. A later mainnet policy evaluation or revert-check would run against a frozen, dev-contaminated fork while the tx goes to live mainnet, so it is refused.
            // The one exemption check; a refusal is the answer.
            let gate = crate::policy::ever_governed::mainnet_mandate_ok(
                mandates,
                machine,
                mandate_active,
                built.label,
                &built.summary_json,
                &crate::policy::ever_governed::Leaf::of(
                    Some(lib),
                    crate::onboard::corridor::action_from_summary(&built.summary_json).as_deref(),
                    Some(cfg),
                    &settings.state_dir(),
                    Some(operator),
                ),
            )
            .and_then(|mandate_ok| authorize_mainnet(non_dev, mandate_ok, paused, machine));
            if let Err(e) = gate {
                audit.record(
                    "execute_action",
                    machine,
                    target_label,
                    AuditOutcome::Refused,
                    &built.summary_json,
                    None,
                    None,
                    None,
                    Some(&e.audit_text()),
                );
                return Err(e);
            }
            // A network where a check found the connection disagreeing with Orbit's reference connections (or a reading through it failed) pauses live actions. Runs after authorize_mainnet, since "not allowed at all" outranks it. A refusal is audited like every other one.
            let endpoints = settings
                .rpc_urls
                .get(&cfg.chain)
                .map(|e| e.list())
                .unwrap_or_default();
            let configured = crate::chain::provider_from_endpoints(&endpoints, "rpc_urls").ok();
            let balances = store
                .lock()
                .unwrap()
                .latest_snapshot(machine)
                .ok()
                .flatten()
                .map(|r| r.balances_json);
            // A pause from a failed reading is cleared here by a fresh agreeing check, and audited.
            let gate = crate::onboard::reference_rpc::confirm_unless_checked_clearing(
                &settings.state_dir(),
                &cfg.chain,
                configured.as_ref().map(|p| (p, endpoints.as_slice())),
                cfg.safe,
                cfg.module,
                balances.as_deref(),
                &crate::onboard::reference_rpc::configured_safe_addresses(settings, &cfg.chain),
                crate::onboard::reference_reads::Tuning::from_fork(&settings.fork),
                true,
                only_closes,
            )
            .await;
            if let Ok(Some(failed_read)) = &gate {
                audit.record(
                    "network_pause_cleared",
                    machine,
                    target_label,
                    AuditOutcome::NetworkPauseCleared,
                    &serde_json::json!({
                        "chain": cfg.chain,
                        "failed_read": crate::redact::no_urls(failed_read),
                        "cleared_by": "a fresh agreeing check against Orbit's reference connections at send time",
                    })
                    .to_string(),
                    None,
                    None,
                    None,
                    None,
                );
            }
            if let Err(e) = gate {
                audit.record(
                    "execute_action",
                    machine,
                    target_label,
                    AuditOutcome::Refused,
                    &built.summary_json,
                    None,
                    None,
                    None,
                    Some(&e.audit_text()),
                );
                return Err(e);
            }
            // Order matters: this runs after authorize_mainnet, since "not allowed at all" (no mandate / dev signer / paused) outranks "the evidence backing this would be fiction".
            //
            // The warm fork stops re-anchoring once a chain takes a dev execution (fork.rs), and it is the default execute-time facts-sim backend when [tenderly] is unconfigured, so mainnet policy would be evaluated against dev state while the tx goes to live mainnet. A configured `dev_rpc_urls.<chain>` is the same hazard, not the cure: `ForkManager::fresh_endpoint` returns it unconditionally for every facts sim, mainnet included. Both conditions refuse.
            let dev_writes = forks.dev_writes(&cfg.chain);
            let dev_endpoint = settings.dev_rpc_urls.contains_key(&cfg.chain);
            if dev_contamination(dev_endpoint, dev_writes).is_some() {
                let cause = if dev_endpoint {
                    format!(
                        "`dev_rpc_urls.{}` is configured, and every facts sim on this chain resolves to it",
                        cfg.chain
                    )
                } else {
                    format!(
                        "this chain's warm fork has taken {dev_writes} dev execution(s), so it no longer re-anchors"
                    )
                };
                let remedy = if dev_endpoint {
                    format!(
                        "remove `dev_rpc_urls.{}` for mainnet operation, or configure [tenderly] as the facts-sim backend",
                        cfg.chain
                    )
                } else {
                    "restart the MCP server for a clean fork (dev-write marks are in-memory), or configure [tenderly] as the facts-sim backend".to_string()
                };
                let e = Error::Config(format!(
                    "refusing a MAINNET execution on chain `{}`: {cause}. Mainnet policy and the \
                     revert-check would be evaluated against dev state while the transaction goes to \
                     the live chain. To proceed: {remedy}.",
                    cfg.chain
                ));
                audit.record(
                    "execute_action",
                    machine,
                    target_label,
                    AuditOutcome::Refused,
                    &built.summary_json,
                    None,
                    None,
                    None,
                    Some(&e.audit_text()),
                );
                return Err(e);
            }
            // Wallet-attached signing provider uses the PRIMARY endpoint (a
            // broadcast is not a read; nonce/tx submission stays on one URL).
            settings
                .rpc_urls
                .get(&cfg.chain)
                .and_then(|e| e.primary())
                .map(|s| s.to_string())
                .ok_or_else(|| Error::Config(format!("no rpc_urls.{}", cfg.chain)))?
        }
        ExecTarget::Dev => {
            // An attached endpoint must prove it is a test copy. A spawned anvil fork (no `dev_rpc_urls` entry) is one by construction.
            if let Some(url) = settings.dev_rpc_urls.get(&cfg.chain)
                && let Err(why) =
                    crate::heap_future::on_heap(|| crate::writes::fork_check::verify_is_fork(url))
                        .await
            {
                let e = Error::Config(format!("Practice run refused: {why}."));
                audit.record(
                    "execute_action",
                    machine,
                    target_label,
                    AuditOutcome::Refused,
                    &built.summary_json,
                    None,
                    None,
                    None,
                    Some(&e.audit_text()),
                );
                return Err(e);
            }
            forks.mark_dev_write(&cfg.chain);
            crate::heap_future::on_heap(|| forks.endpoint(&cfg.chain, settings)).await?
        }
    };
    let parsed = url
        .parse::<reqwest::Url>()
        .map_err(|e| Error::Config(format!("execute endpoint url: {}", e)))?;

    // 3. Receipt check against the target chain's current block. Timed transport: a stalled-but-connected endpoint must fail the request in bounded time.
    let plain = ProviderBuilder::new().connect_client(timed_rpc_client(parsed.clone()));
    // On a live network the agent's first action waits for protection (a funded guardian and the watchdog on this Safe), after the target gate so a dev signer, a missing mandate or the pause answer first.
    if matches!(core.target, ExecTarget::Mainnet)
        && !crate::writes::protection_first::exempt(
            built.label,
            &built.summary_json,
            &core.idempotency_key,
            subscription_action.is_some(),
            declared_exit_evidenced,
        )
    {
        crate::heap_future::on_heap(|| {
            crate::writes::protection_first::check(
                settings,
                store,
                &plain,
                machine,
                cfg,
                chrono::Utc::now().timestamp(),
            )
        })
        .await
        .map_err(|e| Error::Config(e.into()))?;
    }
    let current_block = plain
        .get_block_number()
        .await
        .map_err(|e| Error::Rpc(format!("get_block_number: {}", e)))?;
    let key = call_key(&cfg.chain, machine, operator, built);
    // The receipt's 40 s wall-clock window, checked only for a receipt that is for this call: a receipt for another call keeps refusing as `SimulationRequired`, so the pipeline's expired-receipt retry can never replace it.
    if receipts.peek(&core.sim_receipt, key).is_ok()
        && let Err(e) = crate::writes::receipt_window::check(
            &settings.state_dir(),
            &core.sim_receipt,
            chrono::Utc::now().timestamp(),
        )
    {
        // Spend the expired id so it can never authorize anything later.
        let _ = receipts.verify_and_consume(&core.sim_receipt, key, current_block);
        audit.record(
            "execute_action",
            machine,
            target_label,
            AuditOutcome::Refused,
            &built.summary_json,
            None,
            None,
            None,
            Some(&e.audit_text()),
        );
        return Err(e);
    }
    // Folded into this crate's error first, so the audit line below records this product's own wording (makinax's receipt refusal is neutral).
    if let Err(e) = receipts
        .verify_and_consume(&core.sim_receipt, key, current_block)
        .map_err(Error::from)
    {
        audit.record(
            "execute_action",
            machine,
            target_label,
            AuditOutcome::Refused,
            &built.summary_json,
            None,
            None,
            None,
            Some(&e.audit_text()),
        );
        return Err(e);
    }
    // The receipt is consumed: admit exactly one send of this call through
    // the executor's pre-send hook. Presented inside the spawned sender, just
    // before the send; any early return before that withdraws it on drop.
    let approval = orbit_hook.approve(key);

    // 4. Audit the signature request before signing/broadcasting.
    let selector = if built.data.len() >= 4 {
        format!("0x{}", hex::encode(&built.data[..4]))
    } else {
        "0x".into()
    };
    let sig_params = serde_json::json!({
        "to": format!("{:?}", built.to),
        "selector": selector,
        "args_digest": format!("{:?}", keccak256(&built.data)),
        "sim_receipt": core.sim_receipt,
        "idempotency_key": core.idempotency_key,
        "initiator": core.initiator,
    })
    .to_string();
    audit.record(
        "execute_action",
        machine,
        target_label,
        AuditOutcome::SignatureRequested,
        &sig_params,
        None,
        None,
        None,
        None,
    );

    // 5. Sign + broadcast (alloy fillers handle nonce and gas). A send that times out lands in the Err arm as send_unconfirmed instead of hanging the executor while the node may have accepted it.
    // The one module-signing path: makinax's Executor, built with this product's hook, signing through the same wallet-attached provider (same timed transport, same URL).
    // makinax's Executor sends on its own HTTP client, past the paced transport's check: a test
    // build (acceptance-fixtures) hands it only a loopback RPC, so nothing leaves for a public one.
    if crate::chain::pacing::fixtures_refuses_send_to(url.as_str()) {
        return Err(Error::Config(
            crate::chain::pacing::FIXTURES_SEND_REFUSED.into(),
        ));
    }
    // The nonce is set explicitly rather than filled by alloy at send. Without it the pre-send row records nothing the chain can be queried by, so a crash between node-accept and the row write is undecidable. With it:
    //   nonce still unconsumed  => the tx definitively never landed
    //   nonce consumed          => it did; recover the hash and resolve normally
    // It is also the precondition for replacement/cancellation.
    // Held from the nonce read through the send: two concurrent sends from the same operator would otherwise both read `pending` and take the same slot. Several callers can reach here independently (agent execute, owner approval, the poller's veto-window auto-executor).
    //
    // The cross-process half: another Orbit process waits for its turn at the operator nonce instead of racing for the same slot.
    //
    // A dev execution sends to the warm fork, and a simulation reverting its snapshot meanwhile would erase it, so it also holds the chain's fork turn until this execution is done. Taken last, in the one lock order (see `crate::writes::fork::ForkTurns`).
    let (send_guard, send_gate_guard, fork_turn) = crate::heap_future::on_heap(|| {
        acquire_send_locks(send_lock, send_gate, forks, &cfg.chain, core.target)
    })
    .await?;
    // Authoritative in-flight check, under the send lock: a concurrent same-key call that passed the step-1 check, serialized behind a prior broadcast whose operations row is written while it holds this lock, sees the hash and refuses rather than taking nonce+1 for a transaction already sent.
    if let Some((tx, status)) = already_broadcast(store, &core.idempotency_key)? {
        return Err(refused_in_flight(store, &core.idempotency_key, tx, &status));
    }
    let nonce = plain
        .get_transaction_count(operator)
        .pending()
        .await
        .map_err(|e| Error::Rpc(format!("get_transaction_count({operator:?}): {e}")))?;
    // An open transfer of this wallet keeps its number: this action may take it over, so only one of the two can go through.
    let way_out = take_number::is_way_out(policy_classification, &built.summary_json);
    let taken = if matches!(core.target, ExecTarget::Mainnet) {
        crate::heap_future::on_heap(|| {
            take_number::for_action(
                store,
                settings,
                &plain,
                operator,
                &cfg.chain,
                &core.idempotency_key,
                way_out,
            )
        })
        .await?
    } else {
        None
    };
    let nonce = taken.as_ref().map_or(nonce, |t| t.nonce);
    // An earlier send of this key that got no answer may still arrive: this one goes out at its number, or not at all.
    let (nonce, resent) = if matches!(core.target, ExecTarget::Mainnet) {
        let sending = instead_of::names(std::slice::from_ref(&url));
        crate::heap_future::on_heap(|| {
            crate::writes::same_number::for_send(
                store,
                &plain,
                operator,
                &cfg.chain,
                crate::writes::same_number::Asked {
                    key: &core.idempotency_key,
                    way_out,
                    sending: &sending,
                },
                nonce,
            )
        })
        .await?
    } else {
        (nonce, false)
    };
    // An earlier top-up of the protection wallet under another plan's key may still arrive: this one competes with it for its number, or doesn't go out.
    let rivals = if matches!(core.target, ExecTarget::Mainnet)
        && crate::writes::protection_budget::restricted(&core.idempotency_key)
    {
        let state = settings.state_dir();
        let payer = crate::writes::earlier_top_up::Payer {
            state: &state,
            machine,
            safe: cfg.safe,
            chain: &cfg.chain,
            operator,
        };
        crate::heap_future::on_heap(|| {
            crate::writes::earlier_top_up::competes_with(
                store,
                &plain,
                &payer,
                crate::writes::earlier_top_up::held_of(&state, &core.idempotency_key),
                &core.idempotency_key,
                nonce,
            )
        })
        .await?
    } else {
        vec![]
    };
    // Another unresolved Orbit send (a guardian transfer the network dropped, a gas return)
    // keeps its nonce until it settles: never sign over it, unless this action takes it over.
    let mut own = vec![core.idempotency_key.as_str()];
    if let Some(taken) = taken.as_ref().filter(|t| t.nonce == nonce) {
        own.extend(taken.rows.iter().map(String::as_str));
    }
    if matches!(core.target, ExecTarget::Mainnet)
        && let Some(holder) = crate::writes::nonce_slot::held_by_others(
            &store.lock().unwrap(),
            operator,
            &cfg.chain,
            nonce,
            &own,
        )
        .map_err(Error::Config)?
    {
        return Err(Error::Config(holder.refusal()));
    }
    // The call's hash is on the operation row before its signature is handed on; without the save there is no signature. A payment whose number it takes ends in the same moment.
    let gives_way = taken
        .as_ref()
        .map(|t| t.gives_way(settings.state_dir(), &core.idempotency_key));
    let (signing_wallet, released) = crate::writes::signed_hash::saving_then(
        wallet,
        operator,
        store,
        &core.idempotency_key,
        move |hash| gives_way.as_ref().is_none_or(|g| g.note(hash)),
    );
    let executor = Arc::new(makinax::ext::Executor::new(
        orbit_hook.clone(),
        signing_wallet,
        url.clone(),
    ));
    let mut tx = pin_chain_id(
        TransactionRequest::default()
            .with_from(operator)
            .with_kind(TxKind::Call(built.to))
            .with_input(built.data.clone())
            .with_value(built.value)
            .with_nonce(nonce),
        &cfg.chain,
        core.target,
    );

    // The gas limit is set explicitly, under the same policy as the preflight: alloy's filler would fill `gas` from a raw `eth_estimateGas` with no margin, and EIP-150's 63/64 rule can starve the deepest frame of a module->Safe->router->token chain when the limit merely covers the total.
    //
    // The limit is the one the execute-time preflight proved (`send_limit`), so the transaction that mined on the fork and the transaction that is signed have the same budget. Only when no preflight budget exists (Tenderly backend, or an estimate that failed on the fork) is a fresh live estimate used.
    //
    // The estimate is taken here rather than inside `send_transaction`: an estimate failure surfaces as a typed refusal that definitely did not send, instead of a filler error indistinguishable from a lost broadcast response (which would be recorded as `send_unconfirmed`).
    let live_budget = match crate::heap_future::on_heap(|| {
        crate::writes::gas::budget(&plain, &tx, "live")
    })
    .await
    {
        Ok(b) => Some(b),
        Err(e) if gas_budget.is_some() => {
            tracing::warn!(error = %e, "live gas estimate failed; spending the preflight's budget");
            None
        }
        Err(e) => {
            return Err(Error::Rpc(format!(
                "{e} — refusing to broadcast without a gas budget. NOTHING WAS SENT. An \
                 eth_estimateGas failure on a call the preflight just proved usually means state \
                 moved underneath it: re-simulate."
            )));
        }
    };
    let chosen = crate::writes::gas::send_limit(gas_budget, live_budget.as_ref());
    if let Some(note) = &chosen.divergence {
        tracing::warn!(limit = chosen.limit, note = %note, "gas context divergence");
    }
    tx = tx.with_gas_limit(chosen.limit);
    let protection_budget = crate::writes::protection_budget::enforce(
        &settings.state_dir(),
        &core.idempotency_key,
        machine,
        cfg,
        operator,
        built,
        chosen.limit,
        &plain,
    )
    .await
    .map_err(Error::Config)?;
    if let Some(budget) = &protection_budget {
        budget.apply(&mut tx).map_err(Error::Config)?;
    }
    let mut gas_json = serde_json::json!({
        "limit": chosen.limit,
        "limit_source": chosen.source,
        "preflight": gas_budget.map(|b| b.json()),
        "live_estimate": live_budget.as_ref().map(|b| b.json()),
        "divergence": chosen.divergence,
    });
    if let Some(taken) = &taken {
        crate::heap_future::on_heap(|| taken.price(&plain, &mut tx, &mut gas_json)).await?;
    }
    // The agent wallet must pay this exact send (its limit at the fee it signs with, plus any value) or nothing is sent. Checked before the pre-send row, so a short wallet leaves no "outcome unknown" behind.
    if let Some((have, need)) =
        crate::heap_future::on_heap(|| operator_gas_short(&plain, operator, &tx, chosen.limit))
            .await
    {
        let e = Error::OperatorGasShort {
            chain: cfg.chain.clone(),
            have_wei: have.to_string(),
            need_wei: need.to_string(),
        };
        audit.record(
            "execute_action",
            machine,
            target_label,
            AuditOutcome::Refused,
            &built.summary_json,
            None,
            None,
            None,
            Some(&e.audit_text()),
        );
        return Err(e);
    }
    if let Some(budget) = &protection_budget {
        gas_json["protection_budget"] = serde_json::json!(budget);
    }
    // A lost response here is not proof the tx did not happen, and neither is a cancelled future: the tool's outer deadline, a request cancellation and an owner-page disconnect all drop this future, and a drop mid-`send_transaction` (the hung-RPC case, where the node may have accepted the raw tx) must still leave a row for reconcile. Two defenses:
    //
    // 1. The probe row is written before the send (operator, chain and explicit nonce are already known), so `resolve_by_nonce` has a row to act on whatever happens to this future.
    // 2. The send and its outcome-recording run in a spawned task the caller's cancellation cannot drop mid-flight; we await its handle.
    // Network awaits/simulation must not turn an expired quote into a send. The caller holds the subscription lock through this critical section.
    if let Some(reference) = subscription_payment.as_ref() {
        let review =
            crate::onboard::subscription_consent::load(&settings.state_dir(), &reference.payer)
                .map_err(Error::Config)?
                .ok_or_else(|| Error::Config("Subscription consent unavailable".into()))?;
        crate::onboard::subscription_consent::authorize(
            &settings.state_dir(),
            reference,
            &review.quote.terms.tier_id,
            chrono::Utc::now().timestamp(),
        )
        .map_err(Error::Config)?;
    }
    crate::heap_future::on_heap(|| {
        crate::tools::subscription_checkout_tools::validate_before_send(
            settings,
            machine,
            cfg,
            operator,
            lib,
            built,
            &core.idempotency_key,
            &plain,
        )
    })
    .await
    .map_err(Error::Config)?;
    let mut probe = broadcast_probe_json(operator, cfg, nonce, core, built, &gas_json);
    // What it does in words, whom it pays and when it was signed: for the question before a cancel.
    {
        use crate::writes::sent_words;
        let slot = &mut probe["broadcast_probe"];
        slot["sent_unix"] = serde_json::json!(chrono::Utc::now().timestamp());
        slot[sent_words::WORDS] = serde_json::json!(sent_words::of(&core.sim_receipt));
        slot[sent_words::RECIPIENT] = serde_json::json!(
            crate::onboard::corridor::action_from_summary(&built.summary_json)
                .and_then(|name| lib.get(&name).ok().and_then(sent_words::recipient))
        );
        slot[sent_words::REDUCES] = serde_json::json!(sent_words::reduces(
            policy_classification,
            &built.summary_json
        ));
    }
    // What a send refused before signing leaves: a number nothing was signed for, unless an earlier send may still take it.
    let mut unsent = probe.clone();
    if resent {
        probe["broadcast_probe"][first_send::RESENT] = serde_json::json!(true);
        let earlier = store.lock().unwrap().get_operation(&core.idempotency_key)?;
        if let Some(first) = earlier.as_ref().and_then(first_send::of) {
            probe["broadcast_probe"][first_send::HASHES] = serde_json::json!(first.hashes);
            probe["broadcast_probe"][first_send::RELEASED] = serde_json::json!(first.released);
            probe["broadcast_probe"][first_send::AMOUNTS] =
                serde_json::json!(first.amounts_so_far());
        }
        unsent = probe.clone();
        // Its own earlier send competes with what it was sent in place of, also when this one isn't signed.
        if let Some(first) = earlier.as_ref().and_then(first_send::of)
            && !first.instead_of.is_empty()
        {
            for p in [&mut probe, &mut unsent] {
                p["broadcast_probe"][instead_of::INSTEAD_OF] = serde_json::json!(first.instead_of);
                p["broadcast_probe"][first_send::FEE] = serde_json::json!(first.fee);
                p["broadcast_probe"][instead_of::CLOSES] = serde_json::json!(first.closes);
                p["broadcast_probe"][instead_of::WAY_OUT] = serde_json::json!(first.way_out);
            }
        }
    } else {
        unsent["broadcast_probe"][first_send::NOT_SIGNED] = serde_json::json!(true);
    }
    if let Some(taken) = &taken {
        let mut all = instead_of::hashes(&probe["broadcast_probe"]);
        all.extend(
            taken
                .hashes
                .iter()
                .filter(|h| !all.contains(h))
                .copied()
                .collect::<Vec<_>>(),
        );
        probe["broadcast_probe"][instead_of::INSTEAD_OF] = serde_json::json!(all);
        probe["broadcast_probe"][first_send::FEE] = gas_json[first_send::FEE].clone();
        probe["broadcast_probe"][instead_of::CLOSES] =
            serde_json::json!(policy_classification == Some("exit"));
        probe["broadcast_probe"][instead_of::WAY_OUT] = serde_json::json!(way_out);
    }
    // Whichever of these top-ups is mined, the others are over (`reliability::instead_of`).
    if !rivals.is_empty() {
        let mut all = instead_of::hashes(&probe["broadcast_probe"]);
        all.extend(rivals);
        probe["broadcast_probe"][instead_of::INSTEAD_OF] = serde_json::json!(all);
    }
    let (probe_json, unsent_json) = (probe.to_string(), unsent.to_string());
    let presend_row = crate::indexer::store::OperationRow {
        id: core.idempotency_key.clone(),
        machine: machine.to_string(),
        kind: crate::reliability::operation_kind(built.label).into(),
        // Not `pending`: pending means we know what we sent. From here until the send resolves, we do not know, which is exactly this status.
        status: crate::reliability::status::SEND_UNCONFIRMED.to_string(),
        reason_code: Some("send_in_flight".into()),
        reason: Some(
            "broadcast attempt in flight — if this row persists, the sender died mid-send and \
             the outcome is UNKNOWN (the node may have accepted the tx)"
                .into(),
        ),
        remediation: Some(format!(
            "reconcile resolves this by nonce probe; check the operator's recent transactions \
             on chain `{}` before any manual intervention",
            cfg.chain
        )),
        tx_hash: None,
        detail_json: probe_json.clone(),
        created_unix: chrono::Utc::now().timestamp(),
        updated_unix: chrono::Utc::now().timestamp(),
    };
    match write_presend_row(store, &presend_row) {
        Ok(None) => {}
        Ok(Some((tx, status))) => {
            return Err(refused_in_flight(store, &core.idempotency_key, tx, &status));
        }
        // Refuse to send: without this row, a death mid-send would leave an invisible possibly-broadcast transaction. Nothing has been sent yet, so refusing is clean.
        Err(e) => {
            return Err(Error::Rpc(format!(
                "could not persist the pre-send probe row: {e} — NOT broadcasting (a send the \
                 ledger cannot see is unrecoverable if the sender dies). NOTHING WAS SENT."
            )));
        }
    }
    let call_key = key;
    let send_task = {
        // The cancellation-shielded sender owns both locks, so dropping its caller cannot let a second sender race this still-running task; a successful join returns ownership for the remaining receipt work. A dev execute's fork turn goes with them, so a dropped caller cannot free the fork while the transaction is still going to it.
        let send_guards = (send_guard, send_gate_guard, fork_turn);
        let store = store.clone();
        let machine_owned = machine.to_string();
        let key = core.idempotency_key.clone();
        let kind = crate::reliability::operation_kind(built.label).to_string();
        let chain = cfg.chain.clone();
        let probe_json = probe_json.clone();
        let tx = tx.clone();
        let executor = executor.clone();
        let fee_refusal = taken.as_ref().map(|t| t.refusal());
        spawn_guarded_send(send_guards, async move {
            // Presented before the call: the hook takes this admission.
            approval.presented();
            let prepared = makinax::ext::PreparedTx {
                chain: chain.clone(),
                request: tx,
                call_key: Some(call_key),
            };
            let sent = crate::heap_future::on_heap(|| executor.send_prepared(prepared)).await;
            // The hash saved before the send stays on every row written after it.
            let probe_json = released
                .get()
                .and_then(|hash| first_send::with_hash(&probe_json, *hash))
                .unwrap_or(probe_json);
            let unsigned = released.get().is_none();
            match sent {
                Ok(sent) => {
                    let tx_hash = sent.tx_hash;
                    // The operations ledger, the only thing reconcile scans, gets the hash the instant it is known: a kill in the receipt wait must leave a resolvable row.
                    let row = crate::indexer::store::OperationRow {
                        id: key.clone(),
                        machine: machine_owned,
                        kind,
                        status: crate::reliability::status::PENDING.to_string(),
                        reason_code: None,
                        reason: Some("broadcast; awaiting receipt".into()),
                        remediation: None,
                        tx_hash: Some(format!("{tx_hash:?}")),
                        detail_json: probe_json,
                        created_unix: chrono::Utc::now().timestamp(),
                        updated_unix: chrono::Utc::now().timestamp(),
                    };
                    if let Err(e) = store.lock().unwrap().record_operation(&row) {
                        // Never fail the execution over bookkeeping, but say so loudly: this is the row crash-recovery needs.
                        tracing::warn!(op = %key, error = %e, "could not persist the pre-receipt pending row");
                    }
                    Ok(tx_hash)
                }
                // Refused before signing (the hook runs first; an unusable endpoint fails before any request is built), so this is definitively not a broadcast: the pre-send probe row becomes `never_broadcast` (a same-key retry is then allowed, and the policy reservation is released). A hook refusal is unreachable for a call this execution approved.
                // The same when no signature was handed on: the fees couldn't be read, the key didn't sign, or the hash couldn't be saved.
                Err(e)
                    if not_sent_before_signing(&e).is_some()
                        || (unsigned && node_refused_for_funds(&e.to_string()).is_none()) =>
                {
                    let code = not_sent_before_signing(&e).unwrap_or("send_not_attempted");
                    let row = crate::indexer::store::OperationRow {
                        id: key.clone(),
                        machine: machine_owned,
                        kind,
                        status: crate::reliability::status::NEVER_BROADCAST.to_string(),
                        reason_code: Some(code.into()),
                        reason: Some(format!(
                            "refused before it was signed: {e}. Nothing was broadcast."
                        )),
                        remediation: Some("simulate again, then execute".into()),
                        tx_hash: None,
                        detail_json: unsent_json,
                        created_unix: chrono::Utc::now().timestamp(),
                        updated_unix: chrono::Utc::now().timestamp(),
                    };
                    if let Err(persist) = store.lock().unwrap().record_operation(&row) {
                        // The pre-send probe row stands; reconcile's nonce probe resolves it to `never_broadcast` on its own.
                        tracing::warn!(op = %key, error = %persist, "could not persist the not-sent row — the PRE-SEND probe row remains and reconcile resolves it");
                    }
                    Err(SendFailure {
                        error: not_sent_error(e),
                        refused: true,
                    })
                }
                Err(e) => {
                    // The transport's own error text, as `send_transaction` reported it (the executor carries it unprefixed in `Rpc`).
                    let e = match e {
                        makinax::ext::Error::Rpc(text) => text,
                        other => other.to_string(),
                    };
                    // The node's own "insufficient funds" answer is a refusal at admission. Settled `never_broadcast` now, not left for a nonce probe as "outcome unknown", so the same action can go out at its number as soon as the wallet can pay. A signed one was handed over and may still arrive then: its number stays watched.
                    if let Some((have, need)) = node_refused_for_funds(&e) {
                        let detail_json = if unsigned {
                            unsent_json
                        } else {
                            first_send::gas_refused(&probe_json).unwrap_or(probe_json)
                        };
                        let row = crate::indexer::store::OperationRow {
                            id: key.clone(),
                            machine: machine_owned,
                            kind,
                            status: crate::reliability::status::NEVER_BROADCAST.to_string(),
                            reason_code: Some(
                                crate::reliability::reason_code::OPERATOR_GAS_SHORT.into(),
                            ),
                            reason: Some(
                                "The network refused it because the agent wallet couldn't pay \
                                 the gas."
                                    .into(),
                            ),
                            remediation: Some(
                                "top up the agent wallet's gas, then simulate again and execute \
                                 with the same idempotency_key"
                                    .into(),
                            ),
                            tx_hash: None,
                            detail_json,
                            created_unix: chrono::Utc::now().timestamp(),
                            updated_unix: chrono::Utc::now().timestamp(),
                        };
                        if let Err(persist) = store.lock().unwrap().record_operation(&row) {
                            tracing::warn!(op = %key, error = %persist, "could not persist the not-sent row — the PRE-SEND probe row remains and reconcile resolves it");
                        }
                        let error = if unsigned {
                            Error::OperatorGasShort {
                                chain,
                                have_wei: have,
                                need_wei: need,
                            }
                        } else {
                            Error::SendRefusedForGas {
                                chain,
                                have_wei: have,
                                need_wei: need,
                                idempotency_key: key.clone(),
                            }
                        };
                        return Err(SendFailure {
                            error,
                            refused: true,
                        });
                    }
                    // At a number it took over: something the network still has there pays more. A refusal at admission too, so it isn't sent; its hash and fee stay on the row for the next try at the same number.
                    if let Some(refusal) = fee_refusal.filter(|_| take_number::is_fee_refusal(&e))
                        && let Some(detail_json) = take_number::fee_refused(&probe_json)
                    {
                        let row = crate::indexer::store::OperationRow {
                            id: key.clone(),
                            machine: machine_owned,
                            kind,
                            status: crate::reliability::status::NEVER_BROADCAST.to_string(),
                            reason_code: Some(take_number::FEE_REFUSED_CODE.into()),
                            reason: Some(refusal.into()),
                            remediation: Some("ask again with the same idempotency_key".into()),
                            tx_hash: None,
                            detail_json,
                            created_unix: chrono::Utc::now().timestamp(),
                            updated_unix: chrono::Utc::now().timestamp(),
                        };
                        if let Err(persist) = store.lock().unwrap().record_operation(&row) {
                            tracing::warn!(op = %key, error = %persist, "could not persist the not-sent row — the PRE-SEND probe row remains and reconcile resolves it");
                        }
                        return Err(SendFailure {
                            error: Error::Config(refusal.into()),
                            refused: true,
                        });
                    }
                    let row = crate::indexer::store::OperationRow {
                        id: key.clone(),
                        machine: machine_owned,
                        kind,
                        status: crate::reliability::status::SEND_UNCONFIRMED.to_string(),
                        reason_code: Some("send_response_lost".into()),
                        reason: Some(format!(
                            "send_transaction failed WITHOUT a usable response: {e}. This is NOT \
                             proof the transaction was not broadcast — the node may have accepted \
                             it. Left `send_unconfirmed`, which is exactly the state of not \
                             knowing."
                        )),
                        remediation: Some(format!(
                            "reconcile resolves this by nonce probe; check the operator's recent \
                             transactions on chain `{chain}` before any manual intervention"
                        )),
                        tx_hash: None,
                        detail_json: probe_json,
                        created_unix: chrono::Utc::now().timestamp(),
                        updated_unix: chrono::Utc::now().timestamp(),
                    };
                    if let Err(persist) = store.lock().unwrap().record_operation(&row) {
                        // The recovery-critical row: surface the failure, never swallow it (the pre-send row still stands either way).
                        tracing::warn!(op = %key, error = %persist, "could not persist the send_unconfirmed row — the PRE-SEND probe row remains the recovery artifact");
                    }
                    Err(SendFailure {
                        error: send_outcome_unknown(&e),
                        refused: false,
                    })
                }
            }
        })
    };
    let (send_result, _send_guards) = match send_task.await {
        Ok(pair) => pair,
        Err(join) => {
            return Err(Error::BroadcastUnknown(format!(
                "send task failed: {join} — the broadcast outcome is UNKNOWN; the operation is \
                 recorded `send_unconfirmed` and reconcile resolves it by nonce probe"
            )));
        }
    };
    let tx_hash = match send_result {
        Ok(tx_hash) => tx_hash,
        Err(SendFailure { error, refused }) => {
            // A refused send, by Orbit before signing or by the network at admission, is audited as a refusal, like every other refusal in this function. The unknown outcome arm records no terminal audit line.
            if refused {
                audit.record(
                    "execute_action",
                    machine,
                    target_label,
                    AuditOutcome::Refused,
                    &built.summary_json,
                    None,
                    None,
                    None,
                    Some(&error.audit_text()),
                );
            }
            return Err(error);
        }
    };
    audit.record(
        "execute_action",
        machine,
        target_label,
        AuditOutcome::Broadcast,
        &sig_params,
        None,
        Some(&format!("{:?}", tx_hash)),
        None,
        None,
    );

    // (The pre-receipt `pending` row with the hash was written inside the spawned send task above, the instant the hash was known.)

    // Shorter inside a tool call: its answer has to get out before the call is cut off.
    let wait = crate::tools::call_deadline::receipt_wait(std::time::Duration::from_secs(120));
    let _waited = executor.wait_receipt(tx_hash, wait).await;
    // `executor.wait_receipt` (alloy's `pending.get_receipt()` on the provider the send went out through, under the same 120s timeout) is the wait, not the sole Mined proof: an independent eth_getTransactionReceipt on the primary, then failover, backs it.
    let failover: Vec<String> = settings
        .rpc_urls
        .get(&cfg.chain)
        .map(|e| e.list().into_iter().filter(|u| u != &url).collect())
        .unwrap_or_default();
    let mut receipt =
        crate::heap_future::on_heap(|| confirm_receipt_by_hash(&plain, &failover, tx_hash)).await;

    // Not seeing a receipt inside our window is a fact about this client, not about the chain, so it is never published as `dropped`. Before classifying, ask the chain: poll the receipt again, and ask whether the node holds the transaction at all. See `broadcast_outcome` for why the mempool read is a separate question and why a failed read may never age into a confident negative.
    let outcome = match &receipt {
        Some(r) => BroadcastOutcome::Mined {
            success: r.status(),
        },
        None => {
            // The probes hand back only a status bit, so the receipt itself is stashed here when one turns up during reconciliation; it still has to decode this execution's events. `Mutex` rather than `RefCell` because this future must stay `Send`; the guard is never held across an await.
            let stash: std::sync::Mutex<Option<alloy::rpc::types::TransactionReceipt>> =
                std::sync::Mutex::new(None);
            let (plain_ref, stash_ref) = (&plain, &stash);
            let found = crate::heap_future::on_heap(|| {
                crate::broadcast_outcome::reconcile_broadcast(
                    crate::broadcast_outcome::RECONCILE_ATTEMPTS,
                    crate::broadcast_outcome::RECONCILE_DELAY,
                    || async move {
                        match crate::heap_future::on_heap(|| {
                            plain_ref.get_transaction_receipt(tx_hash)
                        })
                        .await
                        {
                            Ok(Some(r)) => {
                                let ok = r.status();
                                *stash_ref.lock().unwrap() = Some(r);
                                Ok(Some(ok))
                            }
                            Ok(None) => Ok(None),
                            Err(e) => Err(e.to_string()),
                        }
                    },
                    || async move {
                        match crate::heap_future::on_heap(|| {
                            plain_ref.get_transaction_by_hash(tx_hash)
                        })
                        .await
                        {
                            Ok(t) => Ok(t.is_some()),
                            Err(e) => Err(e.to_string()),
                        }
                    },
                )
            })
            .await;
            receipt = stash.into_inner().unwrap();
            found
        }
    };
    if !outcome.is_resolved() {
        // Says the answer was unobtainable rather than negative, which an operator reading `unknown_broadcast` needs to know.
        tracing::warn!(
            tx = ?tx_hash,
            outcome = ?outcome,
            "broadcast outcome unresolved after reconciliation — asserting nothing about the chain"
        );
    }

    let (status, gas_used, block, decoded_events, exec_error) = match &receipt {
        None => (
            // At a shared number, "the chain doesn't have this one" can mean that the first send went through: never `dropped`, whose advice is a new key.
            if (resent || taken.is_some()) && outcome == BroadcastOutcome::NotOnChain {
                exec_status::PENDING.to_string()
            } else {
                outcome.execution_status().to_string()
            },
            None,
            None,
            vec![],
            None,
        ),
        Some(r) => {
            let ok = r.status();
            let events = decode_receipt_events(r);
            let err = if ok {
                None
            } else {
                // A mined revert must EXPLAIN ITSELF.
                //
                // This used to be a bare `plain.call(tx)` under a comment
                // claiming it re-called "at the receipt block". It did not:
                // no `.block()`, no gas limit — an UNBOUNDED call at LATEST.
                // That is precisely the non-equivalent-context defect the
                // fixed on the preflight path, still live on the broadcast
                // path: an out-of-gas revert replays successfully when given
                // unlimited gas at a different block, returns `Ok(_)`, and the
                // agent gets `status: reverted` with NO reason at all.
                //
                // Like-for-like, per the preflight rules: the block the transaction
                // actually mined in, and the gas limit it was actually sent
                // with. If the replay still succeeds, that is itself
                // information — say so rather than returning nothing.
                let mut replay = tx.clone();
                replay.set_gas_limit(r.gas_used);
                let at_block = r
                    .block_number
                    .map(alloy::eips::BlockId::from)
                    .unwrap_or(alloy::eips::BlockId::latest());
                match plain.call(replay).block(at_block).await {
                    Err(e) => e
                        .as_error_resp()
                        .and_then(|p| p.as_revert_data())
                        .map(|b| decode_revert(&b))
                        .or_else(|| {
                            Some(crate::chain::taxonomy::DecodedError {
                                code: "revert_reason_unrecoverable".into(),
                                selector: String::new(),
                                raw: String::new(),
                                known: true,
                                details: None,
                                explanation: format!(
                                    "the transaction mined with status 0 at block {}, but the \
                                     replay returned no decodable revert data: {e}. The revert \
                                     is real; only its reason could not be recovered.",
                                    r.block_number.unwrap_or_default()
                                ),
                                remediation: Some(
                                    "re-run simulate_action against a fresh fork to reproduce it, \
                                     and check the operations ledger for the preserved gas/receipt \
                                     evidence"
                                        .into(),
                                ),
                            })
                        }),
                    // A replay that succeeds with the same gas at the same block means the failure was state-dependent between inclusion and now, or the node re-executed differently. Never silently return "no reason".
                    Ok(_) => Some(crate::chain::taxonomy::DecodedError {
                        code: "reverted_but_replay_succeeded".into(),
                        selector: String::new(),
                        raw: String::new(),
                        known: true,
                        details: None,
                        explanation: format!(
                            "the transaction mined with status 0 at block {}, yet an equivalent \
                             replay at that same block with the same gas limit ({}) SUCCEEDED. \
                             The on-chain failure is authoritative; the discrepancy usually means \
                             state moved within the block (an earlier transaction in the same \
                             block changed what this one read).",
                            r.block_number.unwrap_or_default(),
                            r.gas_used
                        ),
                        remediation: Some(
                            "treat the revert as real and do NOT retry blindly; re-quote or \
                             re-simulate to get current state, and check whether a competing \
                             transaction landed in the same block"
                                .into(),
                        ),
                    }),
                }
            };
            (
                if ok {
                    "success".to_string()
                } else {
                    "reverted".to_string()
                },
                Some(r.gas_used),
                r.block_number,
                events,
                err,
            )
        }
    };

    let mut notes = if resent && outcome == BroadcastOutcome::NotOnChain {
        Some(serde_json::json!({ "pending": RESENT_NOT_SEEN }))
    } else {
        crate::broadcast_outcome::broadcast_notes(&status, &outcome)
    };
    if taken.is_some() {
        notes.get_or_insert_with(|| serde_json::json!({}))["earlier_transfer"] =
            serde_json::json!(take_number::NOTE);
    }
    let mut result = ExecutionResult {
        // Filled by the pipeline, which owns the phase boundaries.
        timings: None,
        // An unsettled broadcast is surfaced with its remediation, so the caller never has to discover the rule elsewhere. Keyed on the outcome the chain established, each with its own advice.
        notes,
        idempotency_key: core.idempotency_key.clone(),
        duplicate: false,
        status: status.clone(),
        tx_hash: Some(format!("{:?}", tx_hash)),
        gas_used,
        block,
        decoded_events: decoded_events.clone(),
        error: exec_error,
        gas: Some(gas_json.clone()),
        core_order: None,
        core_transfer: None,
    };

    // Persist execution-time provenance; later configuration edits cannot retarget history.
    let mut stored_result = serde_json::to_value(&result).unwrap_or_default();
    let summary = serde_json::from_str(&built.summary_json).unwrap_or_default();
    stored_result["activity_provenance"] =
        crate::activity::record_with_library(&summary, &cfg.chain, lib, cfg.safe);
    if let Some(d) = request_digest {
        stored_result[REQUEST_DIGEST_KEY] = serde_json::json!(d);
    }
    // A replay reports where this run happened, not where the replay asked to run.
    crate::writes::run_on::stamp(
        &mut stored_result,
        crate::writes::RunOn::from_target(core.target),
    );
    // 6. Ledger row (idempotent return payload included verbatim).
    let row = ExecutionRow {
        idempotency_key: core.idempotency_key.clone(),
        machine: machine.to_string(),
        initiator: core.initiator.clone(),
        sim_receipt_id: core.sim_receipt.clone(),
        tx_hash: Some(format!("{:?}", tx_hash)),
        status: status.clone(),
        gas_used,
        block,
        decoded_events_json: serde_json::to_string(&decoded_events).unwrap_or_else(|_| "[]".into()),
        result_json: serde_json::to_string(&stored_result).unwrap_or_else(|_| "{}".into()),
        ts_unix: chrono::Utc::now().timestamp(),
        policy_json,
    };
    if let Some(note) = keep_execution(store, &row).await {
        result.notes.get_or_insert_with(|| serde_json::json!({}))["not_saved"] = note.into();
    }
    audit.record(
        "execute_action",
        machine,
        target_label,
        AuditOutcome::Executed,
        &serde_json::json!({
            "status": status,
            "events": decoded_events.len(),
            "idempotency_key": core.idempotency_key,
        })
        .to_string(),
        None,
        Some(&format!("{:?}", tx_hash)),
        None,
        None,
    );

    // 7. Immediate portfolio refresh against the target endpoint (event-driven exception to the poll cadence). Best-effort.
    let refresh_provider = ProviderBuilder::new()
        .connect_client(timed_rpc_client(
            url.parse::<reqwest::Url>().expect("validated above"),
        ))
        .erased();
    if let Err(e) = crate::heap_future::on_heap(|| {
        crate::portfolio::refresh_snapshot(
            machine,
            cfg,
            lib,
            &refresh_provider,
            cfg.read_operator(Some(operator)),
            store,
            settings.mcp.poll_interval_s,
        )
    })
    .await
    {
        tracing::warn!(machine, error = %e, "post-execution portfolio refresh failed");
    }

    Ok(result)
}

/// In [`ExecutionResult::notes`]: the result could not be written down ([`keep_execution`]).
const NOT_SAVED: &str = "The action went out and this is its real result, but Orbit couldn't save it completely yet. Orbit keeps trying. Don't repeat the action.";
const NOT_SAVED_AT_ALL: &str = "The action went out and this is its real result, but Orbit couldn't save it, not even on the action's own record. Orbit keeps trying while it runs. Tell the user that Orbit can't write to its records (the disk may be full), note the transaction hash, and don't repeat the action.";

/// Saves the result of a send that went out. A write that fails is tried again; if it keeps
/// failing the store holds the result and saves it later (`indexer::store::unsaved`). The caller
/// gets the real result either way, with the note this returns: an error would read as "it failed".
async fn keep_execution(
    store: &Arc<Mutex<IndexerStore>>,
    row: &ExecutionRow,
) -> Option<&'static str> {
    for wait_ms in [0, 200, 1_000] {
        tokio::time::sleep(std::time::Duration::from_millis(wait_ms)).await;
        let saved = store.lock().unwrap().insert_execution(row);
        match saved {
            Ok(()) => return None,
            Err(e) => {
                tracing::warn!(op = %row.idempotency_key, tx = ?row.tx_hash, error = %e, "could not save the result of a send that went out")
            }
        }
    }
    let copied = store.lock().unwrap().keep_unsaved(row);
    tracing::error!(op = %row.idempotency_key, tx = ?row.tx_hash, copied, "the result of a send that went out is not saved yet");
    Some(if copied { NOT_SAVED } else { NOT_SAVED_AT_ALL })
}

/// Decode module events from a receipt into transparent JSON values.
fn decode_receipt_events(
    receipt: &alloy::rpc::types::TransactionReceipt,
) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    for log in receipt.inner.logs() {
        if let Ok(ev) = log.log_decode::<IMakinaXModule::PositionManaged>() {
            let d = ev.inner.data;
            out.push(serde_json::json!({
                "event": "PositionManaged",
                "with_valuation": d.withValuation,
                "with_accounting_checks": d.withAccountingChecks,
                "position_id": d.positionId.to_string(),
                "value": d.value.to_string(),
            }));
        } else if let Ok(ev) = log.log_decode::<IMakinaXModule::Swap>() {
            let d = ev.inner.data;
            out.push(serde_json::json!({
                "event": "Swap",
                "swapper_id": d.swapperId,
                "input_token": format!("{:?}", d.inputToken),
                "output_token": format!("{:?}", d.outputToken),
                "input_amount": d.inputAmount.to_string(),
                "output_amount": d.outputAmount.to_string(),
            }));
        } else if let Ok(ev) = log.log_decode::<IMakinaXModule::AllowedInstrRootChanged>() {
            let d = ev.inner.data;
            out.push(serde_json::json!({
                "event": "AllowedInstrRootChanged",
                "old_root": format!("{:?}", d.oldRoot),
                "new_root": format!("{:?}", d.newRoot),
            }));
        }
    }
    // Bridge sends emit an Across deposit event on the module's own tx (not one of the module's own event types above): the cross-chain correlation id (`deposit_id`) the bridge resolver needs to find the matching destination fill.
    if let Some(info) = crate::bridges::across::decode_deposit_logs(receipt.inner.logs()) {
        out.push(serde_json::json!({
            "event": "AcrossDeposit",
            "deposit_id": info.deposit_id.to_string(),
            "dest_chain_id": info.dest_chain_id,
            "input_amount": info.input_amount.to_string(),
            "output_amount": info.output_amount.to_string(),
            "fill_deadline": info.fill_deadline_unix,
        }));
    }
    out
}

/// What reconcile needs to decide an unresolved broadcast without a tx hash: `from` + `chain` + `nonce` make the question answerable against the chain (reconcile cannot query an idempotency key). The original call summary rides along so the row explains itself to a human.
/// A call summary is stored as the JSON it encodes (a summary that isn't JSON stays the string it was).
pub(crate) fn probe_call(summary_json: &str) -> serde_json::Value {
    serde_json::from_str(summary_json)
        .unwrap_or_else(|_| serde_json::Value::String(summary_json.to_string()))
}

fn broadcast_probe_json(
    from: Address,
    cfg: &MachineConfig,
    nonce: u64,
    core: &ExecuteArgsCore,
    built: &BuiltCall,
    gas: &serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "broadcast_probe": {
            "from": format!("{from:?}"),
            "chain": cfg.chain,
            "nonce": nonce,
            "target": core.target.label(),
        },
        // Whose money it is, should the name stand for another wallet by the time it settles.
        (crate::indexer::store::SENT_BY): {"chain": cfg.chain, "safe_address": cfg.safe},
        // The call as JSON, never as a JSON string: every reader (bridge recovery, in-flight NAV, activity) reads `call.kind`, and a string made a bridge read as "unparseable".
        "call": probe_call(&built.summary_json),
        // A row whose broadcast outcome is unknown must carry the budget it would have been sent with.
        "gas": gas,
    })
}

#[cfg(test)]
mod in_flight_dedupe_tests {
    use super::*;
    use crate::indexer::store::OperationRow;

    fn store() -> Arc<Mutex<IndexerStore>> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("idx.sqlite3");
        // Leak the tempdir so the file outlives this call (process-lifetime, test-only).
        std::mem::forget(dir);
        Arc::new(Mutex::new(IndexerStore::open(&path).unwrap()))
    }

    fn op(key: &str, status: &str, tx_hash: Option<&str>) -> OperationRow {
        OperationRow {
            id: key.into(),
            machine: "m1".into(),
            kind: "manage_position".into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: tx_hash.map(String::from),
            detail_json: "{}".into(),
            created_unix: 1,
            updated_unix: 1,
        }
    }

    /// A broadcast recorded under an idempotency key blocks a same-key re-broadcast. This is the row `execute` writes the instant `send_transaction` returns a hash, before the receipt wait and before the `executions` row the original dedupe read.
    #[test]
    fn a_broadcast_operations_row_blocks_a_same_key_resend() {
        let s = store();
        s.lock()
            .unwrap()
            .record_operation(&op(
                "k1",
                crate::reliability::status::PENDING,
                Some("0xabc"),
            ))
            .unwrap();
        let hit = already_broadcast(&s, "k1").unwrap();
        assert_eq!(
            hit,
            Some((
                Some("0xabc".into()),
                crate::reliability::status::PENDING.into()
            )),
            "a pending broadcast row must be seen by the dedupe — the miss here is the \
             double-broadcast window"
        );
    }

    /// Re-executing under the same idempotency key is safe after an unresolved broadcast, by construction at two independent layers. A same-key retry:
    ///
    /// 1. hits the step-1 `get_execution` dedupe and returns the stored result with `duplicate: true` (the row is written for every outcome, not just mined ones), so nothing is signed; and
    /// 2. if the process died before that row was written, hits `already_broadcast`, which sees the hash on the operations row and refuses.
    ///
    /// A new key has no `executions` row and no `operations` row, so it would sign a second transaction beside one that may already have moved the money; the remediation text therefore never advises one.
    #[test]
    fn retrying_under_the_same_idempotency_key_is_safe_after_an_unknown_broadcast() {
        let s = store();
        s.lock()
            .unwrap()
            .record_operation(&op(
                "k-unknown",
                crate::reliability::status::RECEIPT_UNCONFIRMED,
                Some("0x0db847b2"),
            ))
            .unwrap();

        let hit = already_broadcast(&s, "k-unknown").unwrap();
        assert!(
            hit.is_some(),
            "an unresolved broadcast must still block a same-key resend — otherwise the advice \
             `re-running under the same key is safe` is a promise nothing keeps"
        );

        let refusal = in_flight_refusal(
            "k-unknown",
            Some("0x0db847b2"),
            crate::reliability::status::RECEIPT_UNCONFIRMED,
        );
        let msg = refusal.to_string();
        assert!(
            msg.contains("NOT re-broadcasting"),
            "the refusal must say it did not send: {msg}"
        );
    }

    /// An unresolved `send_unconfirmed` row (no hash: the sender died mid-send or got no usable response) blocks a same-key retry. The node may have accepted the tx, and a retry would sign at the next pending nonce so both would mine. It unblocks when reconcile's two-read nonce probe moves the row to a terminal status.
    #[test]
    fn an_unresolved_send_unconfirmed_row_blocks_a_retry() {
        let s = store();
        s.lock()
            .unwrap()
            .record_operation(&op(
                "k2",
                crate::reliability::status::SEND_UNCONFIRMED,
                None,
            ))
            .unwrap();
        assert_eq!(
            already_broadcast(&s, "k2").unwrap(),
            Some((None, crate::reliability::status::SEND_UNCONFIRMED.into())),
            "an unknown broadcast outcome must refuse a same-key retry until resolved"
        );
        // The refusal wording carries the mechanism and the way out.
        let msg =
            in_flight_refusal("k2", None, crate::reliability::status::SEND_UNCONFIRMED).to_string();
        assert!(msg.contains("UNRESOLVED"), "{msg}");
        assert!(msg.contains("SECOND transaction"), "{msg}");
    }

    /// A resolved hash-less row (reconcile confirmed nothing was broadcast) no longer blocks: the same-key retry is the recovery.
    #[test]
    fn a_resolved_never_broadcast_row_unblocks_the_retry() {
        let s = store();
        s.lock()
            .unwrap()
            .record_operation(&op("k3", "failed", None))
            .unwrap();
        assert_eq!(already_broadcast(&s, "k3").unwrap(), None);
    }

    /// No operations row at all: a first execution proceeds normally.
    #[test]
    fn no_operations_row_does_not_block() {
        let s = store();
        assert_eq!(already_broadcast(&s, "fresh").unwrap(), None);
    }
}

#[cfg(test)]
mod send_lifetime_tests {
    use super::*;
    #[tokio::test]
    async fn caller_cancellation_does_not_release_a_live_senders_guards() {
        let dir = tempfile::tempdir().unwrap();
        let local = Arc::new(tokio::sync::Mutex::new(()));
        let gate = crate::writes::send_gate::SendGate::in_state_dir(dir.path());
        let independent = crate::writes::send_gate::SendGate::in_state_dir(dir.path());
        let guards = (local.clone().lock_owned().await, gate.lock().await.unwrap());
        let (started_tx, started) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        let parent = tokio::spawn(async move {
            spawn_guarded_send(guards, async move {
                started_tx.send(()).unwrap();
                wait.await.unwrap(); // synthetic stalled send + persistence
            })
            .await
            .unwrap()
        });
        started.await.unwrap();
        parent.abort();
        let _ = parent.await;
        assert!(local.try_lock().is_err());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), independent.lock())
                .await
                .is_err()
        );
        release.send(()).unwrap();
        let _next = tokio::time::timeout(std::time::Duration::from_secs(2), independent.lock())
            .await
            .unwrap()
            .unwrap();
        assert!(local.try_lock().is_ok());
    }
}

#[cfg(test)]
mod gate_tests {
    use super::authorize_mainnet;
    use crate::error::Error;

    // Mainnet is authorized by a non-dev signer + an active owner-signed mandate, gated by the soft pause. No `allow_mainnet_writes`.

    #[test]
    fn non_dev_signer_active_mandate_not_paused_is_allowed() {
        assert!(authorize_mainnet(true, true, false, "m").is_ok());
    }

    #[test]
    fn dev_signer_refused_with_dev_signer_reason() {
        // Dev signer fails first, even if a mandate is active and unpaused.
        assert!(matches!(
            authorize_mainnet(false, true, false, "m"),
            Err(Error::MainnetDevSigner)
        ));
    }

    #[test]
    fn no_active_mandate_refused_even_with_non_dev_signer() {
        let e = authorize_mainnet(true, false, false, "base_safe");
        match e {
            Err(Error::MainnetMandateRequired(m)) => assert_eq!(m, "base_safe"),
            other => panic!("expected MainnetMandateRequired, got {other:?}"),
        }
    }

    #[test]
    fn corridor_swap_or_harvest_may_authorize_mainnet_without_a_mandate() {
        for label in ["swap", "harvest"] {
            let mandate_ok =
                false || crate::onboard::corridor::corridor_executes_without_mandate_label(label);
            assert!(
                authorize_mainnet(true, mandate_ok, false, "m").is_ok(),
                "{label}"
            );
        }
        let mandate_ok = false
            || crate::onboard::corridor::corridor_executes_without_mandate_label("manage_position");
        assert!(matches!(
            authorize_mainnet(true, mandate_ok, false, "m"),
            Err(Error::MainnetMandateRequired(_))
        ));
        let transfer = crate::onboard::corridor::corridor_executes_without_mandate_from_summary(
            "manage_position",
            r#"{"kind":"manage_position","mgmt_action":"ops.transfer_to_address.USDC"}"#,
        );
        assert!(
            authorize_mainnet(true, transfer, false, "m").is_ok(),
            "transfer_to_address is corridor ops, not a venue position"
        );
    }

    /// Orbit's soft pause holds new risk and lets a declared exit with evidence of reduction through.
    #[test]
    fn the_soft_pause_never_holds_an_evidenced_exit() {
        use super::pause_binds;
        assert!(pause_binds(true, false), "an increase waits while paused");
        assert!(
            !pause_binds(true, true),
            "an evidenced exit passes the pause"
        );
        assert!(!pause_binds(false, false));
        assert!(authorize_mainnet(true, true, pause_binds(true, true), "m").is_ok());
        assert!(matches!(
            authorize_mainnet(true, true, pause_binds(true, false), "m"),
            Err(Error::ExecutionPaused)
        ));
    }

    #[test]
    fn paused_refused_with_paused_reason() {
        assert!(matches!(
            authorize_mainnet(true, true, true, "m"),
            Err(Error::ExecutionPaused)
        ));
    }
}

#[cfg(test)]
mod mined_revert_contract_tests {
    /// `execute_action` always blocks until confirmation, so a mined revert is part of the synchronous contract: the agent must come back with a reason and next steps, never a hash and a shrug. The replay must run like-for-like (at the mined block, with the gas limit used), since an unbounded call at latest replays an out-of-gas revert fine and returns no reason.
    ///
    /// Source-level because the alternative is a live reverting broadcast.
    #[test]
    fn a_mined_revert_never_returns_without_a_stated_reason() {
        const SRC: &str = include_str!("execute.rs");
        // Production prefix only, so this needle can never match its own test (include_str! includes this module too).
        let prod = SRC.split("\n#[cfg(test)]").next().unwrap_or(SRC);
        let at = prod
            .find("A mined revert must EXPLAIN ITSELF")
            .expect("the replay must carry its contract comment");
        let block = &prod[at..(at + 5000).min(prod.len())];

        // Like-for-like: the mined block and the gas the transaction actually used, not latest, not unbounded.
        assert!(
            block.contains("replay.set_gas_limit(r.gas_used)"),
            "the replay must carry the gas the transaction was mined with"
        );
        assert!(
            block.contains(".block(at_block)") && block.contains("r.block_number"),
            "the replay must be pinned to the block the transaction mined in"
        );

        // Both outcomes produce a reason: there is no path from `status: reverted` to an empty explanation.
        assert!(
            block.contains("revert_reason_unrecoverable"),
            "an undecodable revert must say so honestly rather than returning nothing"
        );
        assert!(
            block.contains("reverted_but_replay_succeeded"),
            "a replay that SUCCEEDS is information, not silence"
        );
        // `Ok(_) => None` is the shape of a bare-failure path.
        assert!(
            !block.contains("Ok(_) => None"),
            "a successful replay must never collapse to `None` — that is the bare-failure path"
        );

        // Both classifications carry a remedy the agent can act on.
        let remedies = block.matches("remediation: Some(").count();
        assert!(
            remedies >= 2,
            "every mined-revert classification needs next steps, found {remedies}"
        );
    }

    /// The synchronous contract itself: there is no return-at-broadcast path.
    ///
    /// A byte-grep can only establish that the source still contains an await on the receipt; the behaviour is guarded by `the_payload_an_agent_receives_*` below, which asserts on the returned payload.
    #[test]
    fn the_source_still_awaits_a_receipt() {
        const SRC: &str = include_str!("execute.rs");
        // The wait lives behind the executor with the send (it watches the provider the send went out through), so the await is checked in both halves: this path awaits `wait_receipt`, and `wait_receipt` awaits alloy's receipt.
        let prod = SRC.split("\n#[cfg(test)]").next().unwrap_or(SRC);
        assert!(
            prod.contains("executor.wait_receipt(tx_hash, wait).await"),
            "the broadcast path must await a receipt"
        );
        // makinax is a pinned git dependency; read its executor from cargo's checkout of that rev.
        let exec = std::fs::read_to_string(crate::dep_sources::makinax_src().join("exec.rs"))
            .expect("makinax's exec.rs readable");
        assert!(
            exec.contains("pending.get_receipt()"),
            "the executor's receipt wait must await the receipt"
        );
    }

    /// What an agent actually gets back when Orbit could not establish what happened.
    #[test]
    fn the_payload_an_agent_receives_for_an_unresolved_broadcast_never_advises_a_new_key() {
        use crate::broadcast_outcome::{BroadcastOutcome, broadcast_notes};
        let outcome = BroadcastOutcome::Undetermined {
            why: "503 service unavailable".into(),
        };
        let status = outcome.execution_status();
        let notes = broadcast_notes(status, &outcome).expect("unresolved must carry notes");

        let advice = notes[status].as_str().expect("advice under its status key");
        let low = advice.to_ascii_lowercase();
        assert!(
            !low.contains("to retry, simulate again and execute with a new idempotency key"),
            "the payload must not carry the instruction that defeats idempotency: {advice}"
        );
        assert!(
            low.contains("do not re-run this action under a new idempotency key"),
            "it must say so explicitly, not merely omit it: {advice}"
        );
        assert!(
            low.contains("verify the transaction hash on chain"),
            "it must send the reader to the chain: {advice}"
        );

        // The transport error reaches the reader instead of a log file.
        let told = notes["outcome"].as_str().unwrap();
        assert!(
            told.contains("503 service unavailable"),
            "the reason the answer was unobtainable must be IN the payload: {told}"
        );
    }

    /// The payload for the one negative Orbit is entitled to make; a guard that only checked "never advise a new key" would pass by never resolving anything.
    #[test]
    fn the_payload_an_agent_receives_for_a_genuinely_absent_transaction_still_says_so() {
        use crate::broadcast_outcome::{BroadcastOutcome, broadcast_notes, exec_status};
        let outcome = BroadcastOutcome::NotOnChain;
        let status = outcome.execution_status();
        assert_eq!(status, exec_status::DROPPED);
        let notes = broadcast_notes(status, &outcome).expect("dropped must carry notes");
        let advice = notes[status].as_str().unwrap();
        assert!(
            advice.to_ascii_lowercase().contains("new idempotency key"),
            "a transaction the chain does not have CAN only be re-sent under a fresh key, \
             because the original is refused for as long as its row carries a hash: {advice}"
        );
    }

    /// A settled execution must not be handed advice about retrying.
    #[test]
    fn a_mined_execution_carries_no_broadcast_remediation() {
        use crate::broadcast_outcome::{BroadcastOutcome, broadcast_notes};
        for success in [true, false] {
            let outcome = BroadcastOutcome::Mined { success };
            assert!(
                broadcast_notes(outcome.execution_status(), &outcome).is_none(),
                "a mined transaction needs no broadcast remediation (success={success})"
            );
        }
    }
}

#[cfg(test)]
mod subscription_chain_identity_tests {
    use super::*;

    #[test]
    fn subscription_payer_requires_a_known_chain_identity() {
        assert_eq!(subscription_chain_id("base").unwrap(), 8453);
        assert_eq!(subscription_chain_id("mainnet").unwrap(), 1);
        assert_eq!(subscription_chain_id("ethereum").unwrap(), 1);
        for unknown in ["", "unsupported-chain"] {
            assert!(
                matches!(subscription_chain_id(unknown), Err(Error::Config(message))
                if message.contains("chain identity is unavailable"))
            );
        }
    }
}

#[cfg(test)]
mod not_sent_tests {
    use super::*;

    #[test]
    fn a_hook_refusal_and_an_unusable_endpoint_are_not_sent() {
        assert_eq!(
            not_sent_before_signing(&makinax::ext::Error::HookRefused("no".into())),
            Some("send_refused_by_hook")
        );
        assert_eq!(
            not_sent_before_signing(&makinax::ext::Error::Config("executor rpc url: bad".into())),
            Some("send_not_attempted")
        );
        assert!(matches!(
            not_sent_error(makinax::ext::Error::Config("executor rpc url: bad".into())),
            Error::Config(m) if m.ends_with("NOTHING WAS SENT.")
        ));
        assert!(
            not_sent_error(makinax::ext::Error::HookRefused("no".into()))
                .to_string()
                .contains("NOTHING WAS SENT.")
        );
    }

    /// A transport failure is never classified as not sent: the node may have accepted the transaction.
    #[test]
    fn a_transport_failure_stays_unknown() {
        assert_eq!(
            not_sent_before_signing(&makinax::ext::Error::Rpc("connection reset".into())),
            None
        );
    }
    // The Config arm is real: makinax's `exec` test `an_unusable_url_refuses_every_call` shows an unusable URL returns `Config` from `send_prepared` before any request.
}

#[cfg(test)]
mod lock_order_tests {
    use super::*;

    /// A dev execute and an owner fork session running together must both finish: execute takes the send lock and then the fork turn, as owner sessions do. Each side runs many times, interleaved; a deadlock fails the timeout.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_dev_execute_and_an_owner_fork_session_never_deadlock() {
        let dir = tempfile::tempdir().unwrap();
        let gate = Arc::new(crate::writes::send_gate::SendGate::in_state_dir(dir.path()));
        let send_lock = Arc::new(tokio::sync::Mutex::new(()));
        let forks = Arc::new(ForkManager::new());
        let execute_side = {
            let (gate, send_lock, forks) = (gate.clone(), send_lock.clone(), forks.clone());
            tokio::spawn(async move {
                for _ in 0..200 {
                    let held =
                        acquire_send_locks(&send_lock, &gate, &forks, "base", ExecTarget::Dev)
                            .await
                            .unwrap();
                    tokio::task::yield_now().await;
                    drop(held);
                }
            })
        };
        let owner_side = {
            let (send_lock, forks) = (send_lock.clone(), forks.clone());
            tokio::spawn(async move {
                for _ in 0..200 {
                    // owner_change / checkout / compose / finalize: the send
                    // lock, then the session's fork turn.
                    let _send = send_lock.lock().await;
                    let _turn = forks.exclusive("base").await;
                    tokio::task::yield_now().await;
                }
            })
        };
        // A deadlock never finishes, so the bound only has to exceed a slow run: 200 file-gated rounds take about 14-22 s alone and longer under a loaded full-suite run.
        tokio::time::timeout(std::time::Duration::from_secs(120), async {
            execute_side.await.unwrap();
            owner_side.await.unwrap();
        })
        .await
        .expect("execute and an owner fork session deadlocked on the send lock and the fork turn");
    }

    /// The fork turn rides in the guarded send task with the send locks: a caller dropped mid-send (a deadline, a cancellation, a page disconnect) does not free the fork while the send is still going.
    ///
    /// This drives `spawn_guarded_send`, not `execute`, so it is meaningful only together with the source pin in `tests/lock_discipline.rs` that checks execute bundles `(send_guard, send_gate_guard, fork_turn)` into it.
    #[tokio::test]
    async fn a_dropped_caller_does_not_free_the_fork_mid_send() {
        let dir = tempfile::tempdir().unwrap();
        let gate = crate::writes::send_gate::SendGate::in_state_dir(dir.path());
        let send_lock = Arc::new(tokio::sync::Mutex::new(()));
        let forks = ForkManager::new();
        let (send, gate_guard, turn) =
            acquire_send_locks(&send_lock, &gate, &forks, "base", ExecTarget::Dev)
                .await
                .unwrap();
        let caller = tokio::spawn(async move {
            let task = crate::writes::send_gate::spawn_guarded_send(
                (send, gate_guard, turn),
                tokio::time::sleep(std::time::Duration::from_millis(400)),
            );
            let _ = task.await;
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        caller.abort();
        let _ = caller.await;
        assert!(
            forks.try_exclusive("base").is_none(),
            "the fork turn was freed while the send was still running"
        );
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        assert!(
            forks.try_exclusive("base").is_some(),
            "freed once the send is done"
        );
    }

    /// The fork turn is taken in execute only through the ordered helper.
    #[test]
    fn execute_takes_the_fork_turn_only_through_the_ordered_helper() {
        let src = include_str!("execute.rs");
        let prod = src.split("\n#[cfg(test)]").next().unwrap();
        assert_eq!(
            prod.matches("forks.exclusive(").count(),
            1,
            "one ordered site"
        );
    }
}

#[cfg(test)]
mod unresolved_send_tests {
    use super::*;
    use crate::reliability::status as st;

    fn row(id: &str, status: &str) -> crate::indexer::store::OperationRow {
        crate::indexer::store::OperationRow {
            id: id.into(),
            machine: "m".into(),
            kind: "execute".into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: None,
            detail_json: "{}".into(),
            created_unix: 1,
            updated_unix: 1,
        }
    }

    #[test]
    fn every_unresolved_send_blocks_a_same_key_retry() {
        let store = Arc::new(Mutex::new(
            IndexerStore::open(std::path::Path::new(":memory:")).unwrap(),
        ));
        for st in [st::SEND_UNCONFIRMED, st::MANUAL_CHECK_REQUIRED] {
            store
                .lock()
                .unwrap()
                .record_operation(&row(st, st))
                .unwrap();
            assert!(
                already_broadcast(&store, st).unwrap().is_some(),
                "{st} must block a retry"
            );
        }
        for st in [st::NEVER_BROADCAST, st::PRECONDITION_MISSING] {
            store
                .lock()
                .unwrap()
                .record_operation(&row(st, st))
                .unwrap();
            assert!(
                already_broadcast(&store, st).unwrap().is_none(),
                "{st} is a proven non-send"
            );
        }
        let msg = in_flight_refusal("k", None, st::MANUAL_CHECK_REQUIRED).to_string();
        assert!(msg.contains("list_incomplete_operations"), "{msg}");
    }

    /// Reconcile parks a hash-less send at `pending` for its 120 s confirmation window; with its saved slot it is still unresolved.
    /// A person attested it went through, so it was sent.
    #[test]
    fn a_probed_pending_row_and_an_attested_execution_block_a_same_key_retry() {
        let store = Arc::new(Mutex::new(
            IndexerStore::open(std::path::Path::new(":memory:")).unwrap(),
        ));
        let probe = serde_json::json!({"broadcast_probe": {"from": "0x1111111111111111111111111111111111111111",
            "chain": "base", "nonce": 7, "target": "mainnet", "unconsumed_since": 1}})
        .to_string();
        let mut probed = row("probed", st::PENDING);
        probed.detail_json = probe;
        store.lock().unwrap().record_operation(&probed).unwrap();
        assert!(
            already_broadcast(&store, "probed").unwrap().is_some(),
            "a pending row with a saved slot is still being checked"
        );
        store
            .lock()
            .unwrap()
            .record_operation(&row("attested", st::EXECUTED_ATTESTED))
            .unwrap();
        let (_, status) = already_broadcast(&store, "attested")
            .unwrap()
            .expect("blocked");
        let msg = in_flight_refusal("attested", None, &status).to_string();
        assert!(msg.contains("fresh idempotency key"), "{msg}");
        store
            .lock()
            .unwrap()
            .record_operation(&row("plain", st::PENDING))
            .unwrap();
        assert!(
            already_broadcast(&store, "plain").unwrap().is_none(),
            "a pending row without a saved slot has nothing in flight"
        );
    }
}

#[cfg(test)]
#[path = "execute_uncertain_tests.rs"]
mod uncertain_tests;

/// On a mixed fleet the mainnet gate accepts the signed rules only for what the policy classified as an exit.
#[cfg(test)]
mod mixed_gate_tests {
    use super::mandate_in_force;

    #[test]
    fn a_mixed_fleet_passes_the_mainnet_gate_only_for_an_exit() {
        assert!(mandate_in_force(true, false, None), "a governing mandate");
        assert!(mandate_in_force(false, true, Some("exit")));
        for other in [Some("increase"), Some("neutral"), None] {
            assert!(!mandate_in_force(false, true, other), "{other:?}");
        }
        assert!(!mandate_in_force(false, false, Some("exit")), "not mixed");
    }
}

#[cfg(test)]
#[path = "execute_gas_short_tests.rs"]
mod execute_gas_short_tests;

#[cfg(test)]
mod no_module_tests {
    use super::*;

    /// A Safe without a module can't send: its calls would go to the zero address, which accepts
    /// anything and does nothing. A Safe with one, and a call to a real address, pass.
    #[test]
    fn a_safe_without_a_module_sends_nothing() {
        let toml = |module: Address| -> MachineConfig {
            ::toml::from_str(&format!(
                "chain = \"base\"\nsafe = \"{:?}\"\nmodule = \"{module:?}\"\n",
                Address::repeat_byte(0x5a)
            ))
            .unwrap()
        };
        let module = Address::repeat_byte(0x6b);
        let e = refuse_without_a_module(&toml(Address::ZERO), Address::ZERO).unwrap_err();
        assert!(e.to_string().contains("never set up with Orbit"), "{e}");
        refuse_without_a_module(&toml(Address::ZERO), module).unwrap();
        refuse_without_a_module(&toml(module), module).unwrap();
    }
}
