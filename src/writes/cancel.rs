//! Cancels a send whose outcome Orbit cannot establish. Offered only where reconcile has concluded a human is needed and the row carries the saved slot (operator + nonce); run only with the user's approval quoted from the chat.
//! It sends an empty transfer from the operator to itself at that slot, paid in operator gas; no owner signature is involved.
//!
//! Fee: the higher of the network's current estimate and any fee recorded for the original send or an earlier cancel, plus 12.5%, above the 10% replacement step most nodes require. If that still does not outbid the waiting send, the user is told it is still waiting.
//!
//! Every cancel hash is kept on the row (`cancel_attempts`, oldest first) and each is checked for a receipt before a new cancel is signed, after a send error and while waiting: any of them mining proves the slot is ours.
//! Once both send locks are held the row is read again, and the chain's `latest`/`pending` counts decide whether the slot is still open. An outcome is written only over the row it was decided on.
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
    reliability::{BroadcastProbe, parse_broadcast_probe, settle_reservation, status as st},
    safety::audit_log::AuditOutcome,
};

const CANCELLED_REASON: &str = "Cancelled with your approval: Orbit sent an empty transfer to its own wallet in the original's place, so the original can no longer go through.";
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

/// Offered only where reconcile has finished (`manual_check_required`), no
/// hash was ever learned, the row carries its saved slot, and it was a live
/// send.
pub(crate) fn eligible(op: &OperationRow) -> Option<BroadcastProbe> {
    if op.status != st::MANUAL_CHECK_REQUIRED || op.tx_hash.is_some() {
        return None;
    }
    parse_broadcast_probe(&op.detail_json).filter(|p| p.target != "dev")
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
fn replacement_fees(network: Fees, detail: &serde_json::Value) -> Fees {
    let (mut max_fee, mut priority) = (network.max_fee, network.priority);
    let mut recorded: Vec<&serde_json::Value> = ["/gas", "/gas/protection_budget"]
        .iter()
        .filter_map(|p| detail.pointer(p))
        .collect();
    if let Some(list) = detail.get("cancel_attempts").and_then(|v| v.as_array()) {
        recorded.extend(list);
    }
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
fn saved_cancels(detail: &serde_json::Value) -> Vec<B256> {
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
    for hash in saved_cancels(&detail_of(&row)) {
        match provider.get_transaction_receipt(hash).await {
            Ok(Some(_)) => return Ok(Some(hash)),
            Ok(None) => {}
            Err(_) => return Err(()),
        }
    }
    Ok(None)
}

/// Write an outcome, but only over the row it was decided on: the row must
/// still be an open, hash-less `manual_check_required`, and anything other
/// than `cancelled` (which a receipt proves whoever sent it) must belong to
/// the newest saved cancel (`ours`). A closed or attested row is never
/// touched and its hold never settled. The attempt is always appended, so
/// the history keeps every call. Returns whether the row was written.
fn record_outcome(
    ctx: &PipelineCtx,
    op_id: &str,
    ours: Option<B256>,
    status: &str,
    reason: &str,
    outcome: &str,
) -> bool {
    let now = chrono::Utc::now().timestamp();
    let g = ctx.indexer.lock().unwrap();
    let written = match g.get_operation(op_id) {
        Ok(Some(mut row)) => {
            let mut detail = detail_of(&row);
            let saved = saved_cancels(&detail);
            let open = row.status == st::MANUAL_CHECK_REQUIRED && row.tx_hash.is_none();
            let current = ours.is_none_or(|h| saved.last() == Some(&h));
            if open && (status == st::CANCELLED || current) {
                if let Some(list) = detail
                    .get_mut("cancel_attempts")
                    .and_then(|v| v.as_array_mut())
                {
                    let tag = ours.map(|h| format!("{h:?}"));
                    for entry in list.iter_mut() {
                        if tag.is_some()
                            && entry.get("tx_hash").and_then(|v| v.as_str()) == tag.as_deref()
                        {
                            entry["outcome"] = outcome.into();
                        }
                    }
                }
                row.detail_json = detail.to_string();
                row.status = status.into();
                row.reason = Some(reason.into());
                if status == st::CANCELLED {
                    row.remediation = None;
                }
                row.updated_unix = now;
                let ok = g.record_operation(&row).is_ok();
                if ok && status == st::CANCELLED {
                    settle_reservation(&g, &row.machine, &row.id, st::CANCELLED);
                }
                ok
            } else {
                false
            }
        }
        _ => false,
    };
    let _ = g.record_attempt(
        op_id,
        now,
        status,
        Some("cancel_unresolved_send"),
        Some(reason),
    );
    written
}

fn reply(op_id: &str, outcome: &str, message: &str) -> serde_json::Value {
    serde_json::json!({"operation_id": op_id, "outcome": outcome, "message": message})
}

/// Close the row as cancelled on `hash`'s receipt and report it. If the row
/// moved meanwhile, say what it is now instead.
fn close_cancelled(ctx: &PipelineCtx, op: &OperationRow, hash: B256) -> serde_json::Value {
    if record_outcome(
        ctx,
        &op.id,
        Some(hash),
        st::CANCELLED,
        CANCELLED_REASON,
        "cancelled",
    ) {
        ctx.audit.record(
            "cancel_unresolved_send",
            &op.machine,
            "mainnet",
            AuditOutcome::Executed,
            &serde_json::json!({"operation_id": op.id}).to_string(),
            None,
            Some(&format!("{hash:?}")),
            None,
            None,
        );
    }
    match read_row(ctx, &op.id) {
        Ok(row) if row.status == st::CANCELLED => reply(&op.id, "cancelled", CANCELLED_REASON),
        _ => reply(
            &op.id,
            "resolved_elsewhere",
            "This operation was resolved another way while the cancel ran; its record was left as it is.",
        ),
    }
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
    user_message_quote: &str,
) -> Result<serde_json::Value, String> {
    let quote = user_message_quote.trim();
    if quote.is_empty() {
        return Err(
            "The user's approval, quoted from the chat, is required. Nothing was sent.".into(),
        );
    }
    let op = read_row(ctx, op_id)?;
    let probe = eligible(&op).ok_or(NOT_OFFERED)?;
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
    let transport = alloy::transports::http::ReqwestTransport::with_client(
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
    const UNREADABLE: &str =
        "Orbit could not check an earlier cancel right now. Nothing was sent; try again shortly.";
    // An earlier cancel may already have taken the slot.
    if let Some(hash) = mined_cancel(&signing, ctx, op_id)
        .await
        .map_err(|_| UNREADABLE)?
    {
        return Ok(close_cancelled(ctx, &op, hash));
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
    if let Some(hash) = mined_cancel(&signing, ctx, op_id)
        .await
        .map_err(|_| UNREADABLE)?
    {
        return Ok(close_cancelled(ctx, &op, hash));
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
        if let Some(hash) = mined_cancel(&signing, ctx, op_id)
            .await
            .map_err(|_| UNREADABLE)?
        {
            return Ok(close_cancelled(ctx, &op, hash));
        }
        // Mined already, and none of our cancels: nothing to replace.
        record_outcome(
            ctx,
            op_id,
            None,
            st::MANUAL_CHECK_REQUIRED,
            SLOT_USED,
            "slot_used",
        );
        return Ok(reply(op_id, "slot_used", SLOT_USED));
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
        let mut row = match g.get_operation(op_id) {
            Ok(Some(row)) if eligible(&row).is_some() && row.detail_json == op.detail_json => row,
            _ => return Err(RESOLVED_MEANWHILE.into()),
        };
        let mut detail = detail_of(&row);
        let entry = serde_json::json!({
            "tx_hash": format!("{hash:?}"),
            "nonce": probe.nonce,
            "at_unix": now,
            "max_fee_per_gas": fees.max_fee.to_string(),
            "max_priority_fee_per_gas": fees.priority.to_string(),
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
        g.record_operation(&row)
            .map_err(|_| "The cancel could not be saved first. Nothing was sent.")?;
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
        record_outcome(
            ctx,
            op_id,
            Some(hash),
            st::MANUAL_CHECK_REQUIRED,
            message,
            outcome,
        );
        Ok(reply(op_id, outcome, message))
    };
    if let Err(e) = sent {
        match classify_reply(&e) {
            Reply::Outpriced => return fail("still_waiting", STILL_WAITING),
            Reply::InsufficientFunds => return fail("insufficient_funds", NO_FUNDS),
            // One of our earlier cancels may be what used the slot, or may
            // have gone out after all.
            reply @ (Reply::SlotUsed | Reply::Unknown) => {
                return match mined_cancel(&signing, ctx, op_id).await {
                    Ok(Some(mined)) => Ok(close_cancelled(ctx, &op, mined)),
                    Ok(None) if matches!(reply, Reply::SlotUsed) => fail("slot_used", SLOT_USED),
                    _ => fail("unconfirmed", UNCONFIRMED),
                };
            }
            Reply::AlreadyKnown => {}
        }
    }
    for poll in 0..RECEIPT_POLLS {
        if let Ok(Some(mined)) = mined_cancel(&signing, ctx, op_id).await {
            return Ok(close_cancelled(ctx, &op, mined));
        }
        if poll + 1 < RECEIPT_POLLS {
            tokio::time::sleep(RECEIPT_POLL).await;
        }
    }
    record_outcome(
        ctx,
        op_id,
        Some(hash),
        st::MANUAL_CHECK_REQUIRED,
        WAITING,
        "sent",
    );
    Ok(reply(op_id, "unresolved", WAITING))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the agent relays from a cancel is in plain words: no "slot", no "double-execute".
    #[test]
    fn cancel_replies_are_in_plain_words() {
        for words in [
            CANCELLED_REASON,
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
            "a known hash is not a slot question"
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
            replacement_fees(network, &serde_json::json!({})),
            Fees {
                max_fee: 113,
                priority: 12
            }
        );
        let legacy = serde_json::json!({"gas": {"protection_budget": {"gas_price": 200}}});
        assert_eq!(
            replacement_fees(network, &legacy),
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
            replacement_fees(network, &mixed),
            Fees {
                max_fee: 169,
                priority: 45
            }
        );
        let tip_heavy = Fees {
            max_fee: 8,
            priority: 50,
        };
        let f = replacement_fees(tip_heavy, &serde_json::json!({}));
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
        let no_quote = cancel(&ctx, "op", "  ").await.unwrap_err();
        assert!(no_quote.contains("approval"), "{no_quote}");
        let not_offered = cancel(&ctx, "op", "yes, cancel it").await.unwrap_err();
        assert!(
            not_offered.contains("not one Orbit can cancel"),
            "{not_offered}"
        );
        assert!(not_offered.contains("Nothing was sent"));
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
        assert!(record_outcome(
            &ctx,
            "op",
            Some(a),
            st::CANCELLED,
            CANCELLED_REASON,
            "cancelled"
        ));
        assert_eq!(status_of(&ctx, "op"), st::CANCELLED);
        assert!(spends(&ctx, "op").is_empty(), "released");
        assert!(!record_outcome(
            &ctx,
            "op",
            Some(a),
            st::MANUAL_CHECK_REQUIRED,
            "late",
            "sent"
        ));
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
        assert!(!record_outcome(
            &ctx,
            "att",
            Some(a),
            st::CANCELLED,
            CANCELLED_REASON,
            "cancelled"
        ));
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
        assert!(!record_outcome(
            &ctx,
            "newer",
            Some(a),
            st::MANUAL_CHECK_REQUIRED,
            "old call",
            "sent"
        ));
        assert_eq!(
            ctx.indexer.lock().unwrap().attempts("newer").unwrap().len(),
            1,
            "the old call's outcome is still history"
        );
    }

    // ── Live path, against a local JSON-RPC stub ──────────────────────────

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
        attest_on_estimate: Option<Arc<Mutex<crate::indexer::IndexerStore>>>,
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
        let result = match request["method"].as_str().unwrap() {
            "eth_chainId" => serde_json::json!("0x2105"),
            "eth_feeHistory" => serde_json::json!({"oldestBlock": "0x1",
                "baseFeePerGas": ["0x64", "0x64"], "gasUsedRatio": [0.5], "reward": [["0xa"]]}),
            "eth_getBlockByNumber" => serde_json::Value::Null,
            "eth_estimateGas" => {
                if let Some(store) = state.attest_on_estimate.take() {
                    let g = store.lock().unwrap();
                    let mut row = g.get_operation("op").unwrap().unwrap();
                    row.status = st::EXECUTED_ATTESTED.into();
                    g.record_operation(&row).unwrap();
                }
                serde_json::json!("0x5208")
            }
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
                    state.receipts.insert(earlier, receipt(earlier, operator));
                }
                if let Some(message) = state.send_error {
                    return error(message);
                }
                serde_json::json!(hash)
            }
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
        ctx.operator = Some(operator);
        ctx.wallet = Some(signer.into());
        // Journals the cancel reads live here, never in ~/.orbit.
        ctx.settings.state_dir = Some(tempfile::tempdir().unwrap().keep());
        let mut row = op(st::MANUAL_CHECK_REQUIRED, None, "mainnet", true);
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
        saved_cancels(&serde_json::from_str(&row.detail_json).unwrap())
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
        let out = cancel(&ctx, "op", "yes, cancel it").await.unwrap();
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
            let out = cancel(&ctx, "op", "yes, cancel it").await.unwrap();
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
        let out = cancel(&ctx, "op", "yes").await.unwrap();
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
        let out = cancel(&ctx, "op", "yes").await.unwrap();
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
        let out = cancel(&ctx, "op", "yes").await.unwrap();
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
        let out = cancel(&ctx, "op", "yes").await.unwrap();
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
        let err = cancel(&ctx, "op", "yes").await.unwrap_err();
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
        let out = cancel(&ctx, "op", "yes").await.unwrap();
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
        let err = cancel(&ctx, "op", "yes").await.unwrap_err();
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
        let err = cancel(&ctx, "op", "yes").await.unwrap_err();
        assert!(err.contains("Nothing was sent"), "{err}");
        assert!(stub.lock().unwrap().sends.is_empty());
    }

    /// The row is re-checked once the send locks are held; a person who attested it meanwhile wins.
    #[tokio::test]
    async fn a_row_resolved_while_the_cancel_is_prepared_is_left_alone() {
        let (ctx, stub, _) = live_fixture(in_mempool(), serde_json::json!({}), &[]).await;
        stub.lock().unwrap().attest_on_estimate = Some(ctx.indexer.clone());
        let err = cancel(&ctx, "op", "yes").await.unwrap_err();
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
        let err = cancel(&ctx, "op", "yes").await.unwrap_err();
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
        let out = cancel(&ctx, "op", "yes").await.unwrap();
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
        let err = cancel(&ctx, "op", "yes").await.unwrap_err();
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
        let err = cancel(&ctx, "op", "yes").await.unwrap_err();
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
        let err = cancel(&ctx, "op", "yes").await.unwrap_err();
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
        let out = cancel(&ctx, "op", "yes").await.unwrap();
        assert_eq!(out["outcome"], "cancelled", "{out}");
    }
}
