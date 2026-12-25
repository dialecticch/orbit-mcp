//! Cancels a send that is stuck: one whose outcome Orbit cannot establish (`manual_check_required`, no hash known), or one with a known hash that no block has taken. The row carries the saved slot (operator + nonce).
//! It runs only on the user's answer to a question that names this very send ([`question`]), and sends an empty transfer from the operator to itself at that slot, paid in operator gas; no owner signature is involved.
//!
//! Fee: the higher of the network's current estimate and any fee recorded for the original send or an earlier cancel, plus 12.5%, above the 10% replacement step most nodes require. If that still does not outbid the waiting send, the user is told it is still waiting.
//!
//! Every cancel hash is kept on the row (`cancel_attempts`, oldest first) and each is checked for a receipt before a new cancel is signed, after a send error and while waiting: any of them mining proves the slot is ours.
//! Once both send locks are held the row is read again, and the chain's `latest`/`pending` counts decide whether the slot is still open. An outcome is written only over the row it was decided on.
//!
//! A mined cancel closes nothing by itself: `cancel_follow` closes the row and releases its amount once the cancel is final on two connections, also after a restart.
use alloy::{
    eips::Encodable2718,
    network::TransactionBuilder,
    primitives::{B256, Bytes, U256, keccak256},
    providers::{Provider, ProviderBuilder},
    rpc::types::TransactionRequest,
};

use crate::{
    indexer::store::OperationRow,
    pipeline::PipelineCtx,
    reliability::{BroadcastProbe, first_send, parse_broadcast_probe, status as st},
    safety::audit_log::AuditOutcome,
    writes::{
        cancel_follow::{self, Seen, is_open},
        sent_words,
    },
};

const SLOT_USED: &str = "Another transaction already went out in the original's place. Check whether the original action happened before trying it again, so it does not happen twice.";
const STILL_WAITING: &str = "The earlier send is still waiting with a higher fee, so it can't be replaced right now. It may still go through; check again in a few minutes.";
const NO_FUNDS: &str = "Orbit's wallet doesn't have enough to pay the network fee for the cancel, so it was not sent. Add a little gas to Orbit's wallet and try again.";
const UNCONFIRMED: &str = "Orbit could not confirm the cancel was sent. Check again shortly.";
const WAITING: &str = "The cancel was sent and is waiting to be included. Check again shortly.";
const RESOLVED_MEANWHILE: &str = "This operation was resolved another way while the cancel was being prepared. Nothing was sent.";
const NOT_OFFERED: &str = "This operation is not one Orbit can cancel: Orbit is still checking it, or it has no record of where it waits. Nothing was sent.";

/// Receipt polls after the cancel is accepted, `RECEIPT_POLL` apart.
const RECEIPT_POLLS: u32 = 24;
const RECEIPT_POLL: std::time::Duration = std::time::Duration::from_secs(5);

const ORIGINAL_WENT_THROUGH: &str = "The network took the original before a cancel could be sent. Nothing was sent. Orbit is recording its result; read it again shortly.";
/// The same once the cancel had been handed to the network.
const CANCEL_TOO_LATE: &str = "The network took the original first, so the cancel did nothing. Orbit is recording the original's result; read it again shortly.";
const TRANSFER_MINED: &str = "This transfer has already left the wallet, or its place is used, so it can't be cancelled. Nothing was sent. Orbit keeps following it.";
const TRANSFER_UNCHECKED: &str = "Orbit couldn't check on two connections that this transfer hasn't left the wallet. Nothing was sent; try again shortly.";
const NOT_NAMED: &str = "The question put to the user has to contain Orbit's `cancel_question` for this send, word for word. Nothing was sent. Read it from list_incomplete_operations, ask the user, then pass the question as asked and their answer.";
const OTHER_SEND: &str = "This operation has another transaction now than the one the user was asked about. Nothing was sent. Read it again from list_incomplete_operations and ask again.";

/// A live send that may still be waiting: either nobody knows its hash and reconcile has finished
/// (`manual_check_required`), or its hash is known and Orbit saw its number unused in every block
/// (`cancel_follow`). Payments to the protection wallet have no such row and never qualify.
pub(crate) fn eligible(op: &OperationRow) -> Option<BroadcastProbe> {
    let stuck = if op.tx_hash.is_none() {
        op.status == st::MANUAL_CHECK_REQUIRED
    } else {
        is_open(&op.status) && cancel_follow::is_unmined(&op.detail_json)
    };
    if !stuck || !matches!(op.kind.as_str(), "execute" | "swap" | "bridge") {
        return None;
    }
    parse_broadcast_probe(&op.detail_json).filter(|p| p.target != "dev")
}

/// Orbit's sentence that names this one send. The question the user answers contains it word for
/// word, so a bare "yes" can only mean this send.
pub(crate) fn question(op: &OperationRow, probe: &BroadcastProbe) -> String {
    let detail = detail_of(op);
    let what = sent_words::describe(&detail);
    let stays = if detail["broadcast_probe"][sent_words::REDUCES] == true {
        " If the cancel works, this action won't happen, and whatever it was meant to close, repay or protect stays as it is."
    } else {
        ""
    };
    format!(
        "Cancel this waiting action on {} (operation {}): {what}? This costs a small network fee. The action can still go through first.{stays}",
        probe.chain, op.id
    )
}

/// The hash the user's answer is tied to: the send as last signed, where one is known.
pub(crate) fn send_hash(op: &OperationRow) -> Option<B256> {
    op.tx_hash
        .as_deref()
        .and_then(|h| h.parse().ok())
        .or_else(|| first_send::all_hashes(op).last().copied())
}

/// What the user was asked and what they said.
pub struct Approval<'a> {
    pub question: &'a str,
    pub answer: &'a str,
    pub tx_hash: Option<&'a str>,
}

impl Approval<'_> {
    /// Whether it is about this send, as the row stands now.
    fn covers(&self, op: &OperationRow, probe: &BroadcastProbe) -> Result<(), String> {
        if !self.question.contains(&question(op, probe)) {
            return Err(NOT_NAMED.into());
        }
        let asked = match self.tx_hash.map(str::trim) {
            Some(hash) => Some(hash.parse::<B256>().map_err(|_| OTHER_SEND)?),
            None => None,
        };
        if asked != send_hash(op) {
            return Err(OTHER_SEND.into());
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum Reply {
    SlotUsed,
    Outpriced,
    /// The operator cannot pay the fee: definitely not sent.
    InsufficientFunds,
    /// The node already holds this exact transaction: wait for it.
    AlreadyKnown,
    Unknown,
}

pub fn classify_reply(err: &str) -> Reply {
    let e = err.to_ascii_lowercase();
    if e.contains("nonce too low") || e.contains("nonce has already been used") {
        Reply::SlotUsed
    } else if e.contains("underpriced") {
        Reply::Outpriced
    } else if e.contains("insufficient funds") {
        Reply::InsufficientFunds
    } else if e.contains("already known") || e.contains("known transaction") {
        Reply::AlreadyKnown
    } else {
        Reply::Unknown
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fees {
    max_fee: u128,
    priority: u128,
}

/// A recorded fee, written as a JSON number, a decimal string or a 0x hex string.
fn fee_value(v: &serde_json::Value) -> Option<u128> {
    match v {
        serde_json::Value::Number(n) => n.to_string().parse().ok(),
        serde_json::Value::String(s) => match s.strip_prefix("0x") {
            Some(hex) => u128::from_str_radix(hex, 16).ok(),
            None => s.parse().ok(),
        },
        _ => None,
    }
}

/// +12.5%, rounded up.
fn bump(fee: u128) -> u128 {
    fee.saturating_mul(9).div_ceil(8)
}

/// max(network fee, every fee recorded on the row) + 12.5%. A recorded legacy
/// `gas_price` is both that send's cap and its tip. The tip never exceeds the cap.
fn replacement_fees(
    network: Fees,
    detail: &serde_json::Value,
    shown: &[serde_json::Value],
) -> Fees {
    let (mut max_fee, mut priority) = (network.max_fee, network.priority);
    let mut recorded: Vec<&serde_json::Value> = ["/gas", "/gas/protection_budget"]
        .iter()
        .filter_map(|p| detail.pointer(p))
        .collect();
    if let Some(list) = detail.get("cancel_attempts").and_then(|v| v.as_array()) {
        recorded.extend(list);
    }
    recorded.extend(shown);
    for obj in recorded {
        if let Some(price) = obj.get("gas_price").and_then(fee_value) {
            max_fee = max_fee.max(price);
            priority = priority.max(price);
        }
        if let Some(cap) = obj.get("max_fee_per_gas").and_then(fee_value) {
            max_fee = max_fee.max(cap);
        }
        if let Some(tip) = obj.get("max_priority_fee_per_gas").and_then(fee_value) {
            priority = priority.max(tip);
        }
    }
    let max_fee = bump(max_fee);
    Fees {
        max_fee,
        priority: bump(priority).min(max_fee),
    }
}

fn detail_of(row: &OperationRow) -> serde_json::Value {
    serde_json::from_str(&row.detail_json).unwrap_or_else(|_| serde_json::json!({}))
}

/// Every cancel hash saved on the row, oldest first.
pub(super) fn saved_cancels(detail_json: &str) -> Vec<B256> {
    let detail: serde_json::Value = serde_json::from_str(detail_json).unwrap_or_default();
    detail
        .get("cancel_attempts")
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|a| a.get("tx_hash")?.as_str()?.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

fn read_row(ctx: &PipelineCtx, op_id: &str) -> Result<OperationRow, String> {
    let row = ctx.indexer.lock().unwrap().get_operation(op_id);
    row.map_err(|_| "The operation could not be read. Nothing was sent.".to_string())?
        .ok_or_else(|| "Unknown operation. Nothing was sent.".to_string())
}

/// Has any cancel saved on the row mined? `Err` when a receipt could not be
/// read: that is "unknown", never "absent".
async fn mined_cancel<P: Provider>(
    provider: &P,
    ctx: &PipelineCtx,
    op_id: &str,
) -> Result<Option<B256>, ()> {
    let row = read_row(ctx, op_id).map_err(|_| ())?;
    for hash in saved_cancels(&row.detail_json) {
        match provider.get_transaction_receipt(hash).await {
            Ok(Some(_)) => return Ok(Some(hash)),
            Ok(None) => {}
            Err(_) => return Err(()),
        }
    }
    Ok(None)
}

/// Whether the send itself is mined, by any hash Orbit knows for it. Noted on a row still open, for
/// the ordinary pass to record its result.
async fn original_mined(provider: &impl Provider, ctx: &PipelineCtx, op_id: &str) -> bool {
    let Ok(row) = read_row(ctx, op_id) else {
        return false;
    };
    let Ok(Some(landed)) = first_send::mined_among(provider, &first_send::all_hashes(&row)).await
    else {
        return false;
    };
    if is_open(&row.status) {
        let now = chrono::Utc::now().timestamp();
        let _ = cancel_follow::note(&ctx.indexer, &row, &Seen::Original(landed), now);
    }
    true
}

/// Notes how the newest cancel stands (`ours`), only over the row as it is now and only while it is
/// open. The status stays: closing the row is `cancel_follow`'s. The attempt is always appended,
/// so the history keeps every call. Returns whether the row was written.
fn record_outcome(
    ctx: &PipelineCtx,
    op_id: &str,
    ours: Option<B256>,
    reason: &str,
    outcome: &str,
) -> bool {
    let now = chrono::Utc::now().timestamp();
    let g = ctx.indexer.lock().unwrap();
    let Ok(Some(old)) = g.get_operation(op_id) else {
        return false;
    };
    let current = ours.is_none_or(|h| saved_cancels(&old.detail_json).last() == Some(&h));
    let written = is_open(&old.status) && current && {
        let mut new = old.clone();
        let mut detail = detail_of(&old);
        let tag = ours.map(|h| format!("{h:?}"));
        for entry in detail
            .get_mut("cancel_attempts")
            .and_then(|v| v.as_array_mut())
            .into_iter()
            .flatten()
        {
            if tag.is_some() && entry.get("tx_hash").and_then(|v| v.as_str()) == tag.as_deref() {
                entry["outcome"] = outcome.into();
            }
        }
        new.detail_json = detail.to_string();
        new.reason = Some(reason.into());
        new.updated_unix = now;
        g.replace_operation_if_unchanged(&old, &new)
            .unwrap_or(false)
    };
    let _ = g.record_attempt(
        op_id,
        now,
        &old.status,
        Some("cancel_unresolved_send"),
        Some(reason),
    );
    written
}

fn reply(op_id: &str, outcome: &str, message: &str) -> serde_json::Value {
    serde_json::json!({"operation_id": op_id, "outcome": outcome, "message": message})
}

/// A cancel is mined: closes the row if that is final, else says that it isn't yet. If the row
/// moved meanwhile, says what it is now.
async fn mined_reply(
    ctx: &PipelineCtx,
    provider: &impl Provider,
    op_id: &str,
    probe: &BroadcastProbe,
    hash: B256,
) -> Result<serde_json::Value, String> {
    let row = read_row(ctx, op_id)?;
    if is_open(&row.status) {
        let sending = crate::reliability::instead_of::names(
            ctx.providers.endpoints(&probe.chain).unwrap_or_default(),
        );
        let cancels = saved_cancels(&row.detail_json);
        let seen = cancel_follow::look(provider, &row, probe, &cancels, &sending).await;
        let now = chrono::Utc::now().timestamp();
        let written = cancel_follow::note(&ctx.indexer, &row, &seen, now)
            .map_err(|_| "The cancel went through, but Orbit couldn't save that yet. It checks again by itself.")?;
        if written && matches!(seen, Seen::Final) {
            ctx.audit.record(
                "cancel_unresolved_send",
                &row.machine,
                "mainnet",
                AuditOutcome::Executed,
                &serde_json::json!({"operation_id": row.id}).to_string(),
                None,
                Some(&format!("{hash:?}")),
                None,
                None,
            );
        }
    }
    let row = read_row(ctx, op_id)?;
    Ok(if row.status == st::CANCELLED {
        reply(op_id, "cancelled", cancel_follow::CANCELLED)
    } else if is_open(&row.status)
        && let Some(why) = row
            .reason
            .as_deref()
            .filter(|why| cancel_follow::is_not_final(why))
    {
        reply(op_id, "not_final", why)
    } else if is_open(&row.status) {
        reply(op_id, "unresolved", WAITING)
    } else {
        reply(
            op_id,
            "resolved_elsewhere",
            "This operation was resolved another way while the cancel ran; its record was left as it is.",
        )
    })
}

/// A transfer between networks is cancelled only where both the configured connections and one of
/// Orbit's own show no receipt for any version of it, and its number is unused.
async fn source_not_mined(
    provider: &impl Provider,
    op: &OperationRow,
    probe: &BroadcastProbe,
) -> Result<(), String> {
    use crate::onboard::reference_rpc::{self, Unsent};
    let own = first_send::all_hashes(op);
    match first_send::mined_among(provider, &own).await {
        Ok(None) => {}
        Ok(Some(_)) => return Err(TRANSFER_MINED.into()),
        Err(()) => return Err(TRANSFER_UNCHECKED.into()),
    }
    match reference_rpc::unsent(&probe.chain, probe.from, probe.nonce, &own).await {
        Unsent::Yes => Ok(()),
        Unsent::No => Err(TRANSFER_MINED.into()),
        Unsent::Unread => Err(TRANSFER_UNCHECKED.into()),
    }
}

/// The fees of the waiting send as the network shows it: a row rewritten since may have lost them.
/// `None`: this connection doesn't show it.
async fn fees_on_the_network(
    provider: &impl Provider,
    op: &OperationRow,
) -> Vec<serde_json::Value> {
    let mut seen = Vec::new();
    for hash in first_send::all_hashes(op) {
        if let Ok(Some(tx)) = provider
            .raw_request::<_, Option<serde_json::Value>>("eth_getTransactionByHash".into(), (hash,))
            .await
        {
            seen.push(serde_json::json!({
                "gas_price": tx["gasPrice"],
                "max_fee_per_gas": tx["maxFeePerGas"],
                "max_priority_fee_per_gas": tx["maxPriorityFeePerGas"],
            }));
        }
    }
    seen
}

/// Operator sends that save their signed bytes in a journal instead of a
/// slot marker on a ledger row: guardian funding, credential funding and
/// CCTP claims. Each journal file is JSON with the signed transaction under
/// `raw` or `signed_raw`, at any depth.
const UNMARKED_SEND_JOURNALS: [&str; 3] = ["guardian-funding", "credential-reviews", "cctp-claims"];

/// Every signed transaction in a journal document.
fn journal_raws(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::Object(map) => {
            for (k, child) in map {
                match (k.as_str(), child.as_str()) {
                    ("raw" | "signed_raw", Some(hex)) => out.push(hex.to_string()),
                    _ => journal_raws(child, out),
                }
            }
        }
        serde_json::Value::Array(list) => list.iter().for_each(|c| journal_raws(c, out)),
        _ => {}
    }
}

/// A send Orbit made from the operator that carries no slot marker (guardian or credential funding, a CCTP claim) may be at this slot; its ledger row or journaled signed bytes say so.
/// A journal that cannot be read is "could not check", never "nothing there".
fn unmarked_send_at_slot(ctx: &PipelineCtx, probe: &BroadcastProbe) -> Result<bool, String> {
    use alloy::consensus::{Transaction as _, transaction::SignerRecoverable as _};
    use alloy::eips::Decodable2718 as _;
    const UNCHECKED: &str =
        "Orbit could not check its other sends from this wallet right now. Nothing was sent.";
    let want_chain = crate::chain::chain_id_for(&probe.chain).ok_or(UNCHECKED)?;
    let rows = ctx
        .indexer
        .lock()
        .unwrap()
        .operations_of_kind("guardian_funding")
        .map_err(|_| UNCHECKED)?;
    let from_row = rows.iter().any(|r| {
        let d = detail_of(r);
        d.get("chain").and_then(|v| v.as_str()) == Some(probe.chain.as_str())
            && d.get("nonce").and_then(|v| v.as_u64()) == Some(probe.nonce)
            && d.get("operator")
                .and_then(|v| v.as_str())
                .and_then(|a| a.parse::<alloy::primitives::Address>().ok())
                == Some(probe.from)
    });
    if from_row {
        return Ok(true);
    }
    let state = ctx.settings.state_dir();
    let mut pending_dirs: Vec<std::path::PathBuf> = UNMARKED_SEND_JOURNALS
        .iter()
        .map(|d| state.join(d))
        .collect();
    while let Some(dir) = pending_dirs.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(UNCHECKED.into()),
        };
        for entry in entries {
            let path = entry.map_err(|_| UNCHECKED)?.path();
            let meta = std::fs::symlink_metadata(&path).map_err(|_| UNCHECKED)?;
            if meta.is_dir() {
                pending_dirs.push(path);
                continue;
            }
            if !meta.is_file() || path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let doc: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).map_err(|_| UNCHECKED)?)
                    .map_err(|_| UNCHECKED)?;
            let mut raws = Vec::new();
            journal_raws(&doc, &mut raws);
            for hex in raws {
                let bytes: Bytes = hex.parse().map_err(|_| UNCHECKED)?;
                let tx = alloy::consensus::TxEnvelope::decode_2718(&mut bytes.as_ref())
                    .map_err(|_| UNCHECKED)?;
                if tx.nonce() == probe.nonce
                    && tx.chain_id() == Some(want_chain)
                    && tx.recover_signer().ok() == Some(probe.from)
                {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// Another live, possibly-sent Orbit operation saved the same slot, or an
/// operator send without a slot marker is at it.
fn slot_held_by_another(
    ctx: &PipelineCtx,
    op: &OperationRow,
    probe: &BroadcastProbe,
) -> Result<bool, String> {
    if unmarked_send_at_slot(ctx, probe)? {
        return Ok(true);
    }
    let rows = ctx.indexer.lock().unwrap().probe_operations();
    let rows = rows.map_err(|_| "The ledger could not be read. Nothing was sent.".to_string())?;
    Ok(rows.iter().any(|r| {
        r.id != op.id
            && !matches!(
                r.status.as_str(),
                st::NEVER_BROADCAST | st::NOT_EXECUTED_ATTESTED
            )
            && parse_broadcast_probe(&r.detail_json).is_some_and(|p| {
                p.target != "dev"
                    && p.from == probe.from
                    && p.chain == probe.chain
                    && p.nonce == probe.nonce
            })
    }))
}

pub async fn cancel(
    ctx: &PipelineCtx,
    op_id: &str,
    approval: Approval<'_>,
) -> Result<serde_json::Value, String> {
    let quote = approval.answer.trim();
    if quote.is_empty() {
        return Err(
            "The user's approval, quoted from the chat, is required. Nothing was sent.".into(),
        );
    }
    let op = read_row(ctx, op_id)?;
    let probe = eligible(&op).ok_or(NOT_OFFERED)?;
    approval.covers(&op, &probe)?;
    let cfg = ctx
        .settings
        .machines
        .get(&op.machine)
        .ok_or("This Safe is no longer configured. Nothing was sent.")?;
    if ctx.operator != Some(probe.from) {
        return Err(
            "This send came from a different wallet than Orbit's current one. Nothing was sent."
                .into(),
        );
    }
    let paused = ctx
        .indexer
        .lock()
        .unwrap()
        .execution_paused(ctx.settings.mcp.execution_paused);
    if paused.unwrap_or(true) {
        return Err("Sending is paused in Orbit right now. Nothing was sent.".into());
    }
    let wallet = ctx
        .wallet
        .clone()
        .ok_or("Orbit's signer is not available. Nothing was sent.")?;
    let chain_id =
        crate::chain::chain_id_for(&cfg.chain).ok_or("Unknown network. Nothing was sent.")?;
    let url = ctx
        .settings
        .rpc_urls
        .get(&cfg.chain)
        .and_then(|e| e.primary())
        .ok_or("No provider is configured for this network. Nothing was sent.")?;
    let transport = crate::chain::pacing::PacedHttp::new(
        crate::chain::provider::http_client()
            .map_err(|_| "Provider unavailable. Nothing was sent.")?,
        url.parse()
            .map_err(|_| "Provider address is invalid. Nothing was sent.")?,
    );
    let signing = ProviderBuilder::new()
        .wallet(wallet)
        .connect_client(alloy::rpc::client::RpcClient::new(transport, false));
    if signing.get_chain_id().await.ok() != Some(chain_id) {
        return Err("The provider is on a different network. Nothing was sent.".into());
    }
    // Receipts come from the configured connections together, as everywhere else: one of them alone
    // may refuse to look up a transaction it doesn't have. Fees, the number and the send stay on the
    // one above.
    let reads = ctx
        .providers
        .get(&cfg.chain)
        .map_err(|_| "Provider unavailable. Nothing was sent.")?;
    const UNREADABLE: &str =
        "Orbit could not check an earlier cancel right now. Nothing was sent; try again shortly.";
    // An earlier cancel may already have taken the slot.
    if let Some(hash) = mined_cancel(reads, ctx, op_id)
        .await
        .map_err(|_| UNREADABLE)?
    {
        return mined_reply(ctx, reads, op_id, &probe, hash).await;
    }
    let network = signing
        .estimate_eip1559_fees()
        .await
        .map_err(|_| "Network fees are unavailable right now. Nothing was sent.")?;
    let fees = replacement_fees(
        Fees {
            max_fee: network.max_fee_per_gas,
            priority: network.max_priority_fee_per_gas,
        },
        &detail_of(&op),
        &fees_on_the_network(&signing, &op).await,
    );
    let mut tx = TransactionRequest::default()
        .with_from(probe.from)
        .with_to(probe.from)
        .with_value(U256::ZERO)
        .with_nonce(probe.nonce)
        .with_chain_id(chain_id)
        .with_max_fee_per_gas(fees.max_fee)
        .with_max_priority_fee_per_gas(fees.priority);
    let gas = signing
        .estimate_gas(tx.clone())
        .await
        .map_err(|_| "The network could not price the cancel. Nothing was sent.")?;
    tx = tx.with_gas_limit(gas);
    let guards = crate::writes::execute::acquire_send_locks(
        &ctx.send_lock,
        &ctx.send_gate,
        &ctx.forks,
        &cfg.chain,
        crate::writes::ExecTarget::Mainnet,
    )
    .await
    .map_err(|e| format!("{e}. Nothing was sent."))?;

    // Under the locks: the row as it is now, not as it was before the awaits.
    let op = read_row(ctx, op_id)?;
    let same_slot = eligible(&op)
        .is_some_and(|p| p.from == probe.from && p.chain == probe.chain && p.nonce == probe.nonce);
    if !same_slot {
        return Err(RESOLVED_MEANWHILE.into());
    }
    approval.covers(&op, &probe)?;
    if let Some(hash) = mined_cancel(reads, ctx, op_id)
        .await
        .map_err(|_| UNREADABLE)?
    {
        return mined_reply(ctx, reads, op_id, &probe, hash).await;
    }
    // The chain's view of the slot.
    let latest = signing
        .get_transaction_count(probe.from)
        .latest()
        .await
        .map_err(
            |_| "Orbit could not read its wallet's position on the network. Nothing was sent.",
        )?;
    if latest > probe.nonce {
        // One of our cancels may have mined between the check above and this read; then the slot is ours, not "used by another send".
        if let Some(hash) = mined_cancel(reads, ctx, op_id)
            .await
            .map_err(|_| UNREADABLE)?
        {
            return mined_reply(ctx, reads, op_id, &probe, hash).await;
        }
        // The send itself, where its hash is known: then there is nothing left to check by hand.
        if original_mined(reads, ctx, op_id).await {
            return Ok(reply(op_id, "original_went_through", ORIGINAL_WENT_THROUGH));
        }
        // Mined already, and none of our cancels: nothing to replace.
        record_outcome(ctx, op_id, None, SLOT_USED, "slot_used");
        return Ok(reply(op_id, "slot_used", SLOT_USED));
    }
    if op.kind == "bridge" {
        source_not_mined(reads, &op, &probe).await?;
    }
    // Checked whatever this endpoint's mempool shows; mempools are per node, so a send waiting elsewhere is invisible to a pending count.
    if slot_held_by_another(ctx, &op, &probe)? {
        return Err("Another of Orbit's sends is waiting in that place right now, and a cancel could replace it. Nothing was sent.".into());
    }

    let filled = signing
        .fill(tx)
        .await
        .map_err(|_| "The cancel could not be signed. Nothing was sent.")?;
    let raw: Bytes = filled
        .as_envelope()
        .ok_or("The cancel could not be signed. Nothing was sent.")?
        .encoded_2718()
        .into();
    let hash = keccak256(&raw);
    let now = chrono::Utc::now().timestamp();
    // The signed hash is appended before the send, so a lost response or a restart still lets the next call find it. Only over the row just checked.
    {
        let g = ctx.indexer.lock().unwrap();
        let mut row = op.clone();
        let mut detail = detail_of(&row);
        let entry = serde_json::json!({
            "tx_hash": format!("{hash:?}"),
            "nonce": probe.nonce,
            "at_unix": now,
            "max_fee_per_gas": fees.max_fee.to_string(),
            "max_priority_fee_per_gas": fees.priority.to_string(),
            "question": approval.question,
            "user_message_quote": quote,
            "outcome": "sending",
        });
        match detail
            .get_mut("cancel_attempts")
            .and_then(|v| v.as_array_mut())
        {
            Some(list) => list.push(entry),
            None => detail["cancel_attempts"] = serde_json::json!([entry]),
        }
        row.detail_json = detail.to_string();
        // Only over the very row that was checked: anything else since then stops it here.
        if !g
            .replace_operation_if_unchanged(&op, &row)
            .map_err(|_| "The cancel could not be saved first. Nothing was sent.")?
        {
            return Err(RESOLVED_MEANWHILE.into());
        }
    }
    ctx.audit.record(
        "cancel_unresolved_send",
        &op.machine,
        "mainnet",
        AuditOutcome::SignatureRequested,
        &serde_json::json!({"operation_id": op_id, "nonce": probe.nonce, "user_message_quote": quote})
            .to_string(),
        None,
        None,
        None,
        None,
    );
    // The broadcast owns both send locks, so a cancelled caller cannot free them while the transfer may still be going out.
    let sender = signing.clone();
    let sent = crate::writes::send_gate::spawn_guarded_send(guards, async move {
        sender
            .send_raw_transaction(&raw)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .map(|(sent, _guards)| sent)
    .unwrap_or_else(|e| Err(e.to_string()));

    let fail = |outcome: &str, message: &str| {
        record_outcome(ctx, op_id, Some(hash), message, outcome);
        Ok(reply(op_id, outcome, message))
    };
    if let Err(e) = sent {
        match classify_reply(&e) {
            Reply::Outpriced => return fail("still_waiting", STILL_WAITING),
            Reply::InsufficientFunds => return fail("insufficient_funds", NO_FUNDS),
            // One of our earlier cancels may be what used the slot, or may
            // have gone out after all.
            reply @ (Reply::SlotUsed | Reply::Unknown) => {
                return match mined_cancel(reads, ctx, op_id).await {
                    Ok(Some(mined)) => mined_reply(ctx, reads, op_id, &probe, mined).await,
                    Ok(None) if original_mined(reads, ctx, op_id).await => {
                        fail("original_went_through", CANCEL_TOO_LATE)
                    }
                    Ok(None) if matches!(reply, Reply::SlotUsed) => fail("slot_used", SLOT_USED),
                    _ => fail("unconfirmed", UNCONFIRMED),
                };
            }
            Reply::AlreadyKnown => {}
        }
    }
    for poll in 0..RECEIPT_POLLS {
        if let Ok(Some(mined)) = mined_cancel(reads, ctx, op_id).await {
            return mined_reply(ctx, reads, op_id, &probe, mined).await;
        }
        if original_mined(reads, ctx, op_id).await {
            return fail("original_went_through", CANCEL_TOO_LATE);
        }
        if poll + 1 < RECEIPT_POLLS {
            tokio::time::sleep(RECEIPT_POLL).await;
        }
    }
    record_outcome(ctx, op_id, Some(hash), WAITING, "sent");
    Ok(reply(op_id, "unresolved", WAITING))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the agent relays from a cancel is in plain words: no "slot", no "double-execute".
    #[test]
    fn cancel_replies_are_in_plain_words() {
        for words in [
            cancel_follow::CANCELLED,
            ORIGINAL_WENT_THROUGH,
            CANCEL_TOO_LATE,
            TRANSFER_MINED,
            TRANSFER_UNCHECKED,
            NOT_NAMED,
            OTHER_SEND,
            SLOT_USED,
            STILL_WAITING,
            NO_FUNDS,
            UNCONFIRMED,
            WAITING,
            RESOLVED_MEANWHILE,
            NOT_OFFERED,
        ] {
            let lower = words.to_lowercase();
            for jargon in ["slot", "double-execute", "nonce"] {
                assert!(!lower.contains(jargon), "{jargon}: {words}");
            }
        }
    }
    use crate::reliability::status as st;
    use std::sync::{Arc, Mutex};

    fn op(status: &str, tx: Option<&str>, target: &str, with_probe: bool) -> OperationRow {
        let detail = if with_probe {
            serde_json::json!({"broadcast_probe": {"from": "0x1111111111111111111111111111111111111111",
                "chain": "base", "nonce": 7, "target": target}})
            .to_string()
        } else {
            "{}".into()
        };
        OperationRow {
            id: "op".into(),
            machine: "demo".into(),
            kind: "execute".into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: tx.map(str::to_string),
            detail_json: detail,
            created_unix: 1,
            updated_unix: 1,
        }
    }

    #[test]
    fn cancel_is_offered_only_where_reconcile_cannot_decide() {
        assert_eq!(
            eligible(&op(st::MANUAL_CHECK_REQUIRED, None, "mainnet", true))
                .unwrap()
                .nonce,
            7
        );
        assert!(
            eligible(&op(st::SEND_UNCONFIRMED, None, "mainnet", true)).is_none(),
            "reconcile may still decide"
        );
        assert!(
            eligible(&op(
                st::MANUAL_CHECK_REQUIRED,
                Some("0xab"),
                "mainnet",
                true
            ))
            .is_none(),
            "a known hash counts as stuck only once Orbit saw its number unused in every block"
        );
        assert!(
            eligible(&op(st::MANUAL_CHECK_REQUIRED, None, "dev", true)).is_none(),
            "practice runs are never cancelled live"
        );
        assert!(
            eligible(&op(st::MANUAL_CHECK_REQUIRED, None, "mainnet", false)).is_none(),
            "no saved slot, nothing to replace"
        );
    }

    #[test]
    fn node_replies_map_to_plain_outcomes() {
        assert!(matches!(
            classify_reply("nonce too low: next nonce 8, tx nonce 7"),
            Reply::SlotUsed
        ));
        assert!(matches!(
            classify_reply("replacement transaction underpriced"),
            Reply::Outpriced
        ));
        assert!(matches!(
            classify_reply("transaction underpriced"),
            Reply::Outpriced
        ));
        assert!(matches!(
            classify_reply("insufficient funds for gas * price + value"),
            Reply::InsufficientFunds
        ));
        assert!(matches!(
            classify_reply("already known"),
            Reply::AlreadyKnown
        ));
        assert!(matches!(classify_reply("connection reset"), Reply::Unknown));
    }

    /// max(current network fee, any fee recorded for the original attempt or an earlier cancel) + 12.5%, rounded up.
    #[test]
    fn the_cancel_outbids_the_higher_of_the_network_and_the_recorded_fee() {
        let network = Fees {
            max_fee: 100,
            priority: 10,
        };
        assert_eq!(
            replacement_fees(network, &serde_json::json!({}), &[]),
            Fees {
                max_fee: 113,
                priority: 12
            }
        );
        let legacy = serde_json::json!({"gas": {"protection_budget": {"gas_price": 200}}});
        assert_eq!(
            replacement_fees(network, &legacy, &[]),
            Fees {
                max_fee: 225,
                priority: 225
            }
        );
        // Recorded EIP-1559 fields, hex or decimal, and every earlier cancel's bid.
        let mixed = serde_json::json!({
            "gas": {"max_fee_per_gas": "0x96", "max_priority_fee_per_gas": 5},
            "cancel_attempts": [
                {"max_fee_per_gas": "120", "max_priority_fee_per_gas": "40"},
                {"max_fee_per_gas": "110", "max_priority_fee_per_gas": "20"}
            ]
        });
        assert_eq!(
            replacement_fees(network, &mixed, &[]),
            Fees {
                max_fee: 169,
                priority: 45
            }
        );
        let tip_heavy = Fees {
            max_fee: 8,
            priority: 50,
        };
        let f = replacement_fees(tip_heavy, &serde_json::json!({}), &[]);
        assert!(f.priority <= f.max_fee, "{f:?}");
    }

    #[tokio::test]
    async fn cancel_refuses_without_the_users_quoted_approval_or_an_eligible_row() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&op(st::SEND_UNCONFIRMED, None, "mainnet", true))
            .unwrap();
        let no_quote = cancel_it(&ctx, "  ").await.unwrap_err();
        assert!(no_quote.contains("approval"), "{no_quote}");
        let not_offered = cancel_it(&ctx, "yes, cancel it").await.unwrap_err();
        assert!(
            not_offered.contains("not one Orbit can cancel"),
            "{not_offered}"
        );
        assert!(not_offered.contains("Nothing was sent"));
    }

    fn with_id(mut row: OperationRow, id: &str) -> OperationRow {
        row.id = id.into();
        row
    }

    /// The cancel as an agent calls it after asking the user Orbit's question for the row.
    async fn cancel_it(ctx: &PipelineCtx, answer: &str) -> Result<serde_json::Value, String> {
        let row = read_row(ctx, "op").unwrap();
        let probe = parse_broadcast_probe(&row.detail_json).unwrap();
        let question = format!("Shall I do this? {}", question(&row, &probe));
        let hash = send_hash(&row).map(|h| format!("{h:?}"));
        let approval = Approval {
            question: &question,
            answer,
            tx_hash: hash.as_deref(),
        };
        cancel(ctx, "op", approval).await
    }

    fn reserve(ctx: &PipelineCtx, id: &str) {
        ctx.indexer
            .lock()
            .unwrap()
            .reserve_policy(&crate::indexer::SpendRow {
                machine: "demo".into(),
                ts_unix: chrono::Utc::now().timestamp(),
                kind: "increase".into(),
                notional_raw: "5".into(),
                ref_id: id.into(),
                recipient: None,
            })
            .unwrap();
    }

    fn spends(ctx: &PipelineCtx, id: &str) -> Vec<String> {
        ctx.indexer
            .lock()
            .unwrap()
            .spends_since("demo", 0)
            .unwrap()
            .into_iter()
            .filter(|r| r.ref_id == id)
            .map(|r| r.kind)
            .collect()
    }

    fn status_of(ctx: &PipelineCtx, id: &str) -> String {
        ctx.indexer
            .lock()
            .unwrap()
            .get_operation(id)
            .unwrap()
            .unwrap()
            .status
    }

    fn with_cancels(mut row: OperationRow, hashes: &[B256]) -> OperationRow {
        let mut detail: serde_json::Value = serde_json::from_str(&row.detail_json).unwrap();
        detail["cancel_attempts"] = hashes
            .iter()
            .map(
                |h| serde_json::json!({"tx_hash": format!("{h:?}"), "nonce": 7, "outcome": "sent"}),
            )
            .collect();
        row.detail_json = detail.to_string();
        row
    }

    /// An outcome is written only over the row it was decided on: a late "still sending" never reopens a cancelled row, a cancel never overrides a person's attestation (or releases its committed hold), and a call whose hash is no longer the newest leaves the row to the newer one.
    #[tokio::test]
    async fn a_stale_outcome_never_reopens_a_closed_row_or_overrides_an_attestation() {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let (a, b) = (B256::repeat_byte(0xa), B256::repeat_byte(0xb));
        let row = with_cancels(op(st::MANUAL_CHECK_REQUIRED, None, "mainnet", true), &[a]);
        ctx.indexer.lock().unwrap().record_operation(&row).unwrap();
        reserve(&ctx, "op");
        let now = chrono::Utc::now().timestamp();
        assert!(
            cancel_follow::note(
                &ctx.indexer,
                &read_row(&ctx, "op").unwrap(),
                &Seen::Final,
                now
            )
            .unwrap()
        );
        assert_eq!(status_of(&ctx, "op"), st::CANCELLED);
        assert!(spends(&ctx, "op").is_empty(), "released");
        assert!(!record_outcome(&ctx, "op", Some(a), "late", "sent"));
        assert_eq!(status_of(&ctx, "op"), st::CANCELLED, "never reopened");

        let mut attested = with_cancels(op(st::EXECUTED_ATTESTED, None, "mainnet", true), &[a]);
        attested.id = "att".into();
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&attested)
            .unwrap();
        reserve(&ctx, "att");
        ctx.indexer
            .lock()
            .unwrap()
            .commit_policy_reservation("demo", "att")
            .unwrap();
        // Seen while the row was still open; the attestation came in between.
        assert!(
            !cancel_follow::note(
                &ctx.indexer,
                &with_id(
                    with_cancels(op(st::MANUAL_CHECK_REQUIRED, None, "mainnet", true), &[a]),
                    "att"
                ),
                &Seen::Final,
                now
            )
            .unwrap()
        );
        assert_eq!(status_of(&ctx, "att"), st::EXECUTED_ATTESTED);
        assert_eq!(
            spends(&ctx, "att"),
            ["increase"],
            "the committed spend stays"
        );

        let mut newer = with_cancels(
            op(st::MANUAL_CHECK_REQUIRED, None, "mainnet", true),
            &[a, b],
        );
        newer.id = "newer".into();
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&newer)
            .unwrap();
        assert!(!record_outcome(&ctx, "newer", Some(a), "old call", "sent"));
        assert_eq!(
            ctx.indexer.lock().unwrap().attempts("newer").unwrap().len(),
            1,
            "the old call's outcome is still history"
        );
    }

    // ── Live path, against a local JSON-RPC stub ──────────────────────────

    type Ledger = Arc<Mutex<crate::indexer::IndexerStore>>;

    /// Base's chain id, a 100-wei base fee with a 10-wei tip, a 21000 gas
    /// estimate, and the operator's `latest`/`pending` counts. Knobs choose
    /// the send reply, whether a sent cancel mines at once, whether an
    /// earlier hash mines when a new one is sent, and receipt-read failures.
    #[derive(Default)]
    struct Stub {
        latest: u64,
        pending: u64,
        send_error: Option<&'static str>,
        mine_sent: bool,
        mine_on_send: Option<B256>,
        /// This earlier hash mines when the operator's count is read.
        mine_on_count: Option<B256>,
        receipt_error: bool,
        /// What mines through `mine_on_send` failed.
        mined_failed: bool,
        /// The newest final block is older than every receipt here (block 16).
        not_final: bool,
        /// The first call of this method finds the row changed like this.
        change_on: Option<(&'static str, Ledger, fn(&mut OperationRow))>,
        /// Methods this stand-in doesn't know get an error: a whole pass also asks for other things.
        whole_pass: bool,
        /// The row is a transfer between networks. The ledger never changes a row's kind later.
        bridge: bool,
        operator: alloy::primitives::Address,
        sends: Vec<Bytes>,
        receipts: std::collections::BTreeMap<B256, serde_json::Value>,
    }

    fn receipt(hash: B256, from: alloy::primitives::Address) -> serde_json::Value {
        serde_json::json!({"transactionHash":hash,"transactionIndex":"0x0","blockHash":B256::repeat_byte(5),
            "blockNumber":"0x10","from":from,"to":from,"cumulativeGasUsed":"0x5208","gasUsed":"0x5208",
            "contractAddress":null,"logs":[],"logsBloom":format!("0x{}","00".repeat(256)),
            "status":"0x1","effectiveGasPrice":"0x77359400","type":"0x2"})
    }

    async fn rpc(
        axum::extract::State(state): axum::extract::State<Arc<Mutex<Stub>>>,
        axum::Json(request): axum::Json<serde_json::Value>,
    ) -> axum::Json<serde_json::Value> {
        let mut state = state.lock().unwrap();
        let error = |message: &str| {
            axum::Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],
                "error":{"code":-32000,"message":message}}))
        };
        let method = request["method"].as_str().unwrap();
        if let Some((_, store, change)) = state.change_on.take_if(|(on, ..)| *on == method) {
            let g = store.lock().unwrap();
            let mut row = g.get_operation("op").unwrap().unwrap();
            change(&mut row);
            g.record_operation(&row).unwrap();
        }
        let result = match method {
            "eth_chainId" => serde_json::json!("0x2105"),
            "eth_blockNumber" => serde_json::json!("0x10"),
            "eth_feeHistory" => serde_json::json!({"oldestBlock": "0x1",
                "baseFeePerGas": ["0x64", "0x64"], "gasUsedRatio": [0.5], "reward": [["0xa"]]}),
            "eth_getBlockByNumber" => serde_json::json!({
                "number": if state.not_final { "0xf" } else { "0x10" },
                "timestamp": format!("0x{:x}", chrono::Utc::now().timestamp())}),
            // Everything here was signed at the saved slot, with a fee of 1000, far above the network's.
            "eth_getTransactionByHash" => serde_json::json!({"nonce": "0x7",
                "maxFeePerGas": "0x3e8", "maxPriorityFeePerGas": "0x14"}),
            "eth_estimateGas" => serde_json::json!("0x5208"),
            "eth_getTransactionCount" => {
                if let Some(earlier) = state.mine_on_count.take() {
                    let operator = state.operator;
                    state.receipts.insert(earlier, receipt(earlier, operator));
                }
                let count = if request["params"][1] == "latest" {
                    state.latest
                } else {
                    state.pending
                };
                serde_json::json!(format!("0x{count:x}"))
            }
            "eth_getTransactionReceipt" => {
                if state.receipt_error {
                    return error("upstream timeout");
                }
                let hash: B256 = request["params"][0].as_str().unwrap().parse().unwrap();
                state
                    .receipts
                    .get(&hash)
                    .cloned()
                    .unwrap_or(serde_json::Value::Null)
            }
            "eth_sendRawTransaction" => {
                let raw: Bytes = request["params"][0].as_str().unwrap().parse().unwrap();
                state.sends.push(raw.clone());
                let hash = keccak256(&raw);
                let operator = state.operator;
                if state.mine_sent {
                    state.receipts.insert(hash, receipt(hash, operator));
                }
                if let Some(earlier) = state.mine_on_send.take() {
                    let mut mined = receipt(earlier, operator);
                    if state.mined_failed {
                        mined["status"] = "0x0".into();
                    }
                    state.receipts.insert(earlier, mined);
                }
                if let Some(message) = state.send_error {
                    return error(message);
                }
                serde_json::json!(hash)
            }
            _ if state.whole_pass => return error("not offered here"),
            other => panic!("unexpected RPC method {other}"),
        };
        axum::Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
    }

    /// An offline context whose `demo` Safe (on Base) talks to the stub, with a
    /// random operator key, an eligible row `op` at slot 7 carrying
    /// `recorded_gas` and `earlier` cancels, and a policy hold under `op`.
    async fn live_fixture(
        stub: Stub,
        recorded_gas: serde_json::Value,
        earlier: &[B256],
    ) -> (PipelineCtx, Arc<Mutex<Stub>>, alloy::primitives::Address) {
        let s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let signer = alloy::signers::local::PrivateKeySigner::random();
        let operator = signer.address();
        let stub = Arc::new(Mutex::new(Stub { operator, ..stub }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route("/", axum::routing::post(rpc))
            .with_state(stub.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        ctx.settings
            .rpc_urls
            .insert("base".into(), crate::settings::Endpoints::One(url));
        ctx.providers = {
            use crate::chain::ProvidersExt as _;
            crate::chain::Providers::from_settings(&ctx.settings)
                .await
                .unwrap()
        };
        ctx.operator = Some(operator);
        ctx.wallet = Some(signer.into());
        // Journals the cancel reads live here, never in ~/.orbit.
        ctx.settings.state_dir = Some(tempfile::tempdir().unwrap().keep());
        let mut row = op(st::MANUAL_CHECK_REQUIRED, None, "mainnet", true);
        if stub.lock().unwrap().bridge {
            row.kind = "bridge".into();
        }
        row.detail_json = serde_json::json!({
            "broadcast_probe": {"from": format!("{operator:?}"), "chain": "base", "nonce": 7, "target": "mainnet"},
            "gas": recorded_gas,
        })
        .to_string();
        let row = with_cancels(row, earlier);
        ctx.indexer.lock().unwrap().record_operation(&row).unwrap();
        reserve(&ctx, "op");
        (ctx, stub, operator)
    }

    fn in_mempool() -> Stub {
        Stub {
            latest: 7,
            pending: 8,
            ..Stub::default()
        }
    }

    fn decode(raw: &Bytes) -> alloy::consensus::TxEnvelope {
        use alloy::eips::Decodable2718;
        alloy::consensus::TxEnvelope::decode_2718(&mut raw.as_ref()).unwrap()
    }

    fn saved_hashes(ctx: &PipelineCtx) -> Vec<B256> {
        let row = ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation("op")
            .unwrap()
            .unwrap();
        saved_cancels(&row.detail_json)
    }

    #[tokio::test]
    async fn an_accepted_cancel_takes_the_slot_closes_the_row_and_releases_the_hold() {
        use alloy::consensus::Transaction;
        let (ctx, stub, operator) = live_fixture(
            Stub {
                mine_sent: true,
                ..in_mempool()
            },
            serde_json::json!({"protection_budget": {"gas_price": 1_000_000_000_000u64}}),
            &[],
        )
        .await;
        // A practice run on a fork at the same slot is not a live send.
        let mut rehearsal = op(st::DEV_COMPLETED, None, "dev", true);
        rehearsal.id = "rehearsal".into();
        rehearsal.detail_json = serde_json::json!({"broadcast_probe": {
            "from": format!("{operator:?}"), "chain": "base", "nonce": 7, "target": "dev"}})
        .to_string();
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&rehearsal)
            .unwrap();
        let out = cancel_it(&ctx, "yes, cancel it").await.unwrap();
        assert_eq!(out["outcome"], "cancelled", "{out}");
        let sends = stub.lock().unwrap().sends.clone();
        assert_eq!(sends.len(), 1);
        let tx = decode(&sends[0]);
        assert_eq!(tx.nonce(), 7, "the saved slot");
        assert_eq!(
            tx.to(),
            Some(operator),
            "an empty transfer to Orbit's own wallet"
        );
        assert_eq!(tx.value(), U256::ZERO);
        assert_eq!(
            tx.max_fee_per_gas(),
            1_125_000_000_000,
            "the recorded fee outranks the network's, plus 12.5%"
        );
        assert_eq!(saved_hashes(&ctx), [keccak256(&sends[0])]);
        assert_eq!(status_of(&ctx, "op"), st::CANCELLED);
        assert_eq!(
            ctx.indexer
                .lock()
                .unwrap()
                .attempts("op")
                .unwrap()
                .last()
                .unwrap()
                .status,
            st::CANCELLED
        );
        assert!(
            spends(&ctx, "op").is_empty(),
            "proven non-execution releases the hold"
        );
    }

    #[tokio::test]
    async fn plain_node_replies_are_reported_and_keep_the_row_open() {
        for (reply, outcome) in [
            ("nonce too low: next nonce 8, tx nonce 7", "slot_used"),
            ("replacement transaction underpriced", "still_waiting"),
            (
                "insufficient funds for gas * price + value",
                "insufficient_funds",
            ),
        ] {
            let (ctx, _stub, _) = live_fixture(
                Stub {
                    send_error: Some(reply),
                    ..in_mempool()
                },
                serde_json::json!({}),
                &[],
            )
            .await;
            let out = cancel_it(&ctx, "yes, cancel it").await.unwrap();
            assert_eq!(out["outcome"], outcome, "{out}");
            let message = out["message"].as_str().unwrap();
            assert!(
                !message.contains("0x"),
                "no hashes in the user's text: {message}"
            );
            assert_eq!(status_of(&ctx, "op"), st::MANUAL_CHECK_REQUIRED);
            assert_eq!(
                spends(&ctx, "op"),
                ["increase"],
                "an undecided send keeps its hold"
            );
        }
    }

    /// "already known": the node has our cancel already, so Orbit waits for it.
    #[tokio::test]
    async fn an_already_known_cancel_is_awaited_not_reported_as_a_failure() {
        let (ctx, _stub, _) = live_fixture(
            Stub {
                send_error: Some("already known"),
                mine_sent: true,
                ..in_mempool()
            },
            serde_json::json!({}),
            &[],
        )
        .await;
        let out = cancel_it(&ctx, "yes").await.unwrap();
        assert_eq!(out["outcome"], "cancelled", "{out}");
    }

    /// An unknown send error keeps the signed hash on the row, so a later call can still find the cancel if it went through.
    #[tokio::test]
    async fn the_saved_hash_survives_an_unknown_send_error() {
        let (ctx, stub, _) = live_fixture(
            Stub {
                send_error: Some("connection reset by peer"),
                ..in_mempool()
            },
            serde_json::json!({}),
            &[],
        )
        .await;
        let out = cancel_it(&ctx, "yes").await.unwrap();
        assert_eq!(out["outcome"], "unconfirmed", "{out}");
        let sent = keccak256(&stub.lock().unwrap().sends[0]);
        assert_eq!(saved_hashes(&ctx), [sent]);
        assert_eq!(status_of(&ctx, "op"), st::MANUAL_CHECK_REQUIRED);
    }

    /// An earlier cancel that has since mined closes the row without sending anything new.
    #[tokio::test]
    async fn an_earlier_cancels_receipt_closes_the_row_without_a_new_send() {
        let earlier = B256::repeat_byte(0xa);
        let (ctx, stub, operator) =
            live_fixture(in_mempool(), serde_json::json!({}), &[earlier]).await;
        stub.lock()
            .unwrap()
            .receipts
            .insert(earlier, receipt(earlier, operator));
        let out = cancel_it(&ctx, "yes").await.unwrap();
        assert_eq!(out["outcome"], "cancelled", "{out}");
        assert!(stub.lock().unwrap().sends.is_empty());
        assert_eq!(status_of(&ctx, "op"), st::CANCELLED);
    }

    /// Every saved hash is kept and re-checked: an earlier cancel that mines while the new one is refused as "nonce too low" is found.
    #[tokio::test]
    async fn an_earlier_cancel_that_mines_meanwhile_is_found_after_a_used_slot_reply() {
        let earlier = B256::repeat_byte(0xa);
        let (ctx, stub, _) = live_fixture(
            Stub {
                send_error: Some("nonce too low"),
                mine_on_send: Some(earlier),
                ..in_mempool()
            },
            serde_json::json!({}),
            &[earlier],
        )
        .await;
        let out = cancel_it(&ctx, "yes").await.unwrap();
        assert_eq!(out["outcome"], "cancelled", "{out}");
        let sent = keccak256(&stub.lock().unwrap().sends[0]);
        assert_eq!(saved_hashes(&ctx), [earlier, sent], "kept, not overwritten");
        assert_eq!(status_of(&ctx, "op"), st::CANCELLED);
    }

    /// A receipt that could not be read is not "no receipt".
    #[tokio::test]
    async fn an_unreadable_earlier_receipt_stops_before_signing() {
        let (ctx, stub, _) = live_fixture(
            Stub {
                receipt_error: true,
                ..in_mempool()
            },
            serde_json::json!({}),
            &[B256::repeat_byte(0xa)],
        )
        .await;
        let err = cancel_it(&ctx, "yes").await.unwrap_err();
        assert!(err.contains("Nothing was sent"), "{err}");
        assert!(stub.lock().unwrap().sends.is_empty());
    }

    /// A slot already mined is reported without signing anything.
    #[tokio::test]
    async fn a_mined_slot_is_reported_without_sending() {
        let (ctx, stub, _) = live_fixture(
            Stub {
                latest: 8,
                pending: 8,
                ..Stub::default()
            },
            serde_json::json!({}),
            &[],
        )
        .await;
        let out = cancel_it(&ctx, "yes").await.unwrap();
        assert_eq!(out["outcome"], "slot_used", "{out}");
        assert!(stub.lock().unwrap().sends.is_empty());
        assert_eq!(status_of(&ctx, "op"), st::MANUAL_CHECK_REQUIRED);
    }

    /// When another live Orbit send holds the same slot, the cancel could replace it, so nothing is sent.
    #[tokio::test]
    async fn a_slot_another_send_holds_is_never_replaced() {
        let (ctx, stub, operator) = live_fixture(in_mempool(), serde_json::json!({}), &[]).await;
        let mut other = op(st::PENDING, Some("0xab"), "mainnet", true);
        other.id = "other".into();
        other.detail_json = serde_json::json!({"broadcast_probe": {
            "from": format!("{operator:?}"), "chain": "base", "nonce": 7, "target": "mainnet"}})
        .to_string();
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&other)
            .unwrap();
        let err = cancel_it(&ctx, "yes").await.unwrap_err();
        assert!(err.contains("Nothing was sent"), "{err}");
        assert!(stub.lock().unwrap().sends.is_empty());
    }

    /// A dropped bridge send still waiting at the slot is never replaced, even after the pipeline recorded its bridge outcome over the detail that carried the slot marker.
    #[tokio::test]
    async fn a_dropped_bridge_waiting_at_the_slot_is_never_replaced() {
        let (ctx, stub, operator) = live_fixture(in_mempool(), serde_json::json!({}), &[]).await;
        let mut other = op(st::PENDING, Some("0xab"), "mainnet", true);
        other.id = "other".into();
        other.kind = "bridge".into();
        other.detail_json = serde_json::json!({"broadcast_probe": {
            "from": format!("{operator:?}"), "chain": "base", "nonce": 7, "target": "mainnet"}})
        .to_string();
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&other)
            .unwrap();
        // The pipeline's final record: a PendingBridge-shaped detail.
        other.detail_json =
            serde_json::json!({"bridge": "across_v4", "state": "sent", "source_chain": "base"})
                .to_string();
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&other)
            .unwrap();
        let err = cancel_it(&ctx, "yes").await.unwrap_err();
        assert!(err.contains("Nothing was sent"), "{err}");
        assert!(stub.lock().unwrap().sends.is_empty());
    }

    /// The row is re-checked once the send locks are held; a person who attested it meanwhile wins.
    #[tokio::test]
    async fn a_row_resolved_while_the_cancel_is_prepared_is_left_alone() {
        let (ctx, stub, _) = live_fixture(in_mempool(), serde_json::json!({}), &[]).await;
        stub.lock().unwrap().change_on = Some(("eth_estimateGas", ctx.indexer.clone(), |row| {
            row.status = st::EXECUTED_ATTESTED.into()
        }));
        let err = cancel_it(&ctx, "yes").await.unwrap_err();
        assert!(err.contains("Nothing was sent"), "{err}");
        assert!(stub.lock().unwrap().sends.is_empty());
        assert_eq!(status_of(&ctx, "op"), st::EXECUTED_ATTESTED);
    }

    /// A paused Orbit sends nothing, the cancel included.
    #[tokio::test]
    async fn a_paused_orbit_sends_no_cancel() {
        let (ctx, stub, _) = live_fixture(in_mempool(), serde_json::json!({}), &[]).await;
        ctx.indexer
            .lock()
            .unwrap()
            .set_flag("execution_paused", "true")
            .unwrap();
        let err = cancel_it(&ctx, "yes").await.unwrap_err();
        assert!(
            err.contains("paused") && err.contains("Nothing was sent"),
            "{err}"
        );
        assert!(stub.lock().unwrap().sends.is_empty());
    }

    /// An earlier cancel that mines between the receipt check and the count read is what used the slot: the row closes as cancelled, never as "used by another transaction".
    #[tokio::test]
    async fn a_cancel_that_mines_just_before_the_count_read_is_not_slot_used() {
        let earlier = B256::repeat_byte(0xa);
        let (ctx, stub, _) = live_fixture(
            Stub {
                latest: 8,
                pending: 8,
                mine_on_count: Some(earlier),
                ..Stub::default()
            },
            serde_json::json!({}),
            &[earlier],
        )
        .await;
        let out = cancel_it(&ctx, "yes").await.unwrap();
        assert_eq!(out["outcome"], "cancelled", "{out}");
        assert!(stub.lock().unwrap().sends.is_empty());
        assert_eq!(status_of(&ctx, "op"), st::CANCELLED);
    }

    /// A signed transfer from `signer` at Base slot 7, as a journal saves it.
    async fn signed_at_slot_7(signer: &alloy::signers::local::PrivateKeySigner) -> Bytes {
        let wallet = alloy::network::EthereumWallet::from(signer.clone());
        let tx = TransactionRequest::default()
            .with_from(signer.address())
            .with_to(alloy::primitives::Address::repeat_byte(0x22))
            .with_value(U256::from(1))
            .with_nonce(7)
            .with_chain_id(8453)
            .with_gas_limit(21_000)
            .with_max_fee_per_gas(100)
            .with_max_priority_fee_per_gas(10);
        let envelope = tx.build(&wallet).await.unwrap();
        envelope.encoded_2718().into()
    }

    /// A guardian funding send waiting at the slot carries no slot marker, but its ledger row names its operator, network and nonce, so the cancel must not replace it.
    #[tokio::test]
    async fn a_waiting_guardian_funding_send_at_the_slot_is_never_replaced() {
        let (ctx, stub, operator) = live_fixture(in_mempool(), serde_json::json!({}), &[]).await;
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&OperationRow {
                id: "guardian-funding:1".into(),
                machine: "demo".into(),
                kind: "guardian_funding".into(),
                status: st::PENDING.into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: Some(format!("{:?}", B256::repeat_byte(0xc))),
                detail_json: serde_json::json!({"chain": "base", "operator": operator,
                    "nonce": 7, "funding_source": "operator_native"})
                .to_string(),
                created_unix: 1,
                updated_unix: 1,
            })
            .unwrap();
        let err = cancel_it(&ctx, "yes").await.unwrap_err();
        assert!(err.contains("Nothing was sent"), "{err}");
        assert!(stub.lock().unwrap().sends.is_empty());
        assert_eq!(status_of(&ctx, "op"), st::MANUAL_CHECK_REQUIRED);
    }

    /// A guardian funding send at the slot that this endpoint's mempool does not show is still never replaced.
    #[tokio::test]
    async fn a_funding_send_this_node_does_not_show_is_never_replaced() {
        let (ctx, stub, operator) = live_fixture(
            Stub {
                latest: 7,
                pending: 7,
                ..Stub::default()
            },
            serde_json::json!({}),
            &[],
        )
        .await;
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&OperationRow {
                id: "guardian-funding:1".into(),
                machine: "demo".into(),
                kind: "guardian_funding".into(),
                status: st::PENDING.into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: Some(format!("{:?}", B256::repeat_byte(0xc))),
                detail_json: serde_json::json!({"chain": "base", "operator": operator,
                    "nonce": 7, "funding_source": "operator_native"})
                .to_string(),
                created_unix: 1,
                updated_unix: 1,
            })
            .unwrap();
        let err = cancel_it(&ctx, "yes").await.unwrap_err();
        assert!(err.contains("Nothing was sent"), "{err}");
        assert!(stub.lock().unwrap().sends.is_empty());
    }

    /// A credential funding send keeps its signed bytes in a journal and no ledger row; one at the slot must not be replaced either.
    #[tokio::test]
    async fn a_waiting_credential_funding_send_at_the_slot_is_never_replaced() {
        let (mut ctx, stub, _) = live_fixture(in_mempool(), serde_json::json!({}), &[]).await;
        let signer = alloy::signers::local::PrivateKeySigner::random();
        ctx.operator = Some(signer.address());
        ctx.wallet = Some(signer.clone().into());
        stub.lock().unwrap().operator = signer.address();
        let mut row = ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation("op")
            .unwrap()
            .unwrap();
        row.detail_json = serde_json::json!({"broadcast_probe": {
            "from": format!("{:?}", signer.address()), "chain": "base", "nonce": 7, "target": "mainnet"}})
        .to_string();
        ctx.indexer.lock().unwrap().record_operation(&row).unwrap();
        let journal = ctx
            .settings
            .state_dir()
            .join("credential-reviews")
            .join("ab12");
        std::fs::create_dir_all(&journal).unwrap();
        let raw = signed_at_slot_7(&signer).await;
        std::fs::write(
            journal.join("funding-0.json"),
            serde_json::json!({"plan_hash": B256::repeat_byte(1), "step": 0, "nonce": 7,
                "raw": raw, "hash": keccak256(&raw), "broadcasts": 1})
            .to_string(),
        )
        .unwrap();
        let err = cancel_it(&ctx, "yes").await.unwrap_err();
        assert!(err.contains("Nothing was sent"), "{err}");
        assert!(stub.lock().unwrap().sends.is_empty());

        // A journal at another slot, or from another wallet, does not block it.
        std::fs::write(
            journal.join("funding-0.json"),
            serde_json::json!({"nonce": 7, "raw": signed_at_slot_7(
                &alloy::signers::local::PrivateKeySigner::random()).await})
            .to_string(),
        )
        .unwrap();
        stub.lock().unwrap().mine_sent = true;
        let out = cancel_it(&ctx, "yes").await.unwrap();
        assert_eq!(out["outcome"], "cancelled", "{out}");
    }

    // ── A send with a known hash, and what becomes of a cancel ────────────
}
