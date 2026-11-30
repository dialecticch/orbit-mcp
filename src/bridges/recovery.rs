//! Typed recovery for a bridge op row that still carries the pre-receipt
//! probe shape. `writes/execute.rs` persists `{broadcast_probe, call, gas}`
//! before and right after the send; the canonical [`PendingBridge`] is written
//! only when the execute future returns. A future dropped during the receipt
//! wait, or a process that dies there, leaves the probe shape behind under
//! kind "bridge", where no resolver could read it.
//!
//! Every reader of a bridge row asks [`classify`], so "is this row a bridge
//! record" has one answer. Recovery binds the row to the chain: the receipt
//! for the row's own hash must come from the probe's operator at the probe's
//! nonce, call this machine's module, and carry the burn the persisted order
//! describes. Anything else is refused and the row stays visible and pending.

use std::sync::{Arc, Mutex};

use alloy::{
    consensus::Transaction as _,
    primitives::{Address, B256, U256},
    providers::Provider,
    rpc::types::TransactionReceipt,
    sol_types::SolEvent,
};
use serde::{Deserialize, Serialize};

use super::{
    BridgeKind, PendingBridge,
    cctp_discover::{DepositForBurn, DiscoveredBurn},
    metadata,
};
use crate::{
    chain::Providers,
    indexer::{EventRow, IndexerStore, store::OperationRow},
    reliability::{BroadcastProbe, parse_broadcast_probe, reason_code, status},
    settings::{MachineConfig, Settings},
};

/// The order fields the probe row persists (`writes/build.rs` writes
/// `{"kind":"bridge","order":BridgeOrderArgs}`), readable in both builds.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ProbeOrder {
    pub bridge_id: u16,
    pub dest_chain: String,
    #[serde(default)]
    pub recipient: Option<String>,
    pub input_token: String,
    pub output_token: String,
    pub input_amount: String,
    pub min_output_amount: String,
}

/// A bridge send whose canonical record was never written.
pub(crate) struct ProbeBridge {
    pub probe: BroadcastProbe,
    pub order: ProbeOrder,
    pub cctp_route: Option<metadata::Route>,
}

/// What a kind "bridge" op row's `detail_json` actually is.
pub(crate) enum BridgeRow {
    Canonical(PendingBridge),
    Probe(ProbeBridge),
    Unreadable(String),
}

pub(crate) fn classify(op: &OperationRow) -> BridgeRow {
    if let Ok(p) = serde_json::from_str::<PendingBridge>(&op.detail_json) {
        return BridgeRow::Canonical(p);
    }
    let Some(probe) = parse_broadcast_probe(&op.detail_json) else {
        return BridgeRow::Unreadable("neither a bridge record nor a broadcast probe".to_string());
    };
    let value: serde_json::Value = serde_json::from_str(&op.detail_json).unwrap_or_default();
    // Older rows carry the call as a JSON string.
    let call = match &value["call"] {
        serde_json::Value::String(text) => serde_json::from_str(text).unwrap_or_default(),
        other => other.clone(),
    };
    let call = &call;
    if call["kind"] != "bridge" {
        return BridgeRow::Unreadable(format!(
            "broadcast probe for a `{}` call, not a bridge",
            call["kind"].as_str().unwrap_or("unknown")
        ));
    }
    let order = match serde_json::from_value::<ProbeOrder>(call["order"].clone()) {
        Ok(order) => order,
        Err(e) => return BridgeRow::Unreadable(format!("bridge order unreadable: {e}")),
    };
    let cctp_route = call
        .get("cctp_route")
        .filter(|r| !r.is_null())
        .and_then(|r| serde_json::from_value(r.clone()).ok());
    BridgeRow::Probe(ProbeBridge {
        probe,
        order,
        cctp_route,
    })
}

/// The in-transit record a broadcast bridge's probe row stands for until its canonical record
/// is written: the persisted order, state `sent`, the row's own hash as `source_tx`, and no
/// `sent_block` (a reader confirms it from the receipt before counting it as left).
/// `None` without a hash or for an unknown bridge id or destination.
pub(crate) fn provisional_record(op: &OperationRow, probe: &ProbeBridge) -> Option<PendingBridge> {
    let tx = op.tx_hash.as_deref()?;
    let order = &probe.order;
    let kind = BridgeKind::from_id(order.bridge_id)?;
    let dest_chain_id = crate::chain::chain_id_for(&order.dest_chain)?;
    serde_json::from_value(serde_json::json!({
        "cctp_route": probe.cctp_route,
        "bridge": kind.label(),
        "bridge_id": order.bridge_id,
        "source_chain": probe.probe.chain,
        "dest_chain": order.dest_chain,
        "dest_chain_id": dest_chain_id,
        "input_token": order.input_token,
        "output_token": order.output_token,
        "input_amount": order.input_amount,
        "min_output_amount": order.min_output_amount,
        "output_amount": order.min_output_amount,
        "recipient": order.recipient.clone().unwrap_or_default(),
        "source_tx": tx,
        "sent_unix": op.created_unix,
        "state": "sent",
    }))
    .ok()
}

/// The canonical record, or nothing. Readers that cannot act on a probe row
/// use this instead of a raw deserialize so they share one definition.
pub fn canonical(op: &OperationRow) -> Option<PendingBridge> {
    match classify(op) {
        BridgeRow::Canonical(p) => Some(p),
        _ => None,
    }
}

pub(crate) enum Recovery {
    /// The record rebuilt from the receipt, with a note when the persisted
    /// order's floor differed from the burn's fee.
    Recovered(PendingBridge, Option<String>),
    /// Mined and reverted: no tokens left the Safe.
    Reverted,
    /// The hash is known but the chain has no receipt yet.
    NoReceipt,
    /// The transaction is not this row's bridge send.
    Refused(String),
    /// Nothing recovers this shape yet; the row keeps its current handling.
    Unsupported(String),
    /// A read failed; nothing is asserted this pass.
    Unavailable(String),
}

fn block_of(receipt: &TransactionReceipt) -> Option<u64> {
    receipt.block_hash.and(receipt.block_number)
}

/// Bind the row's hash to the probe's sender, nonce and callee before trusting
/// anything in the receipt.
pub(crate) async fn recover(
    op: &OperationRow,
    probe: &ProbeBridge,
    providers: &Providers,
    settings: &Settings,
) -> Recovery {
    let Some(tx_hash) = op.tx_hash.as_deref() else {
        return Recovery::Unsupported(
            "no transaction hash; the nonce probe decides this row".to_string(),
        );
    };
    let Some(cfg) = settings.machines.get(&op.machine) else {
        return Recovery::Unavailable(format!("machine `{}` is not configured", op.machine));
    };
    if probe.probe.chain != cfg.chain {
        return Recovery::Refused(format!(
            "probe chain `{}` differs from machine chain `{}`",
            probe.probe.chain, cfg.chain
        ));
    }
    let Ok(hash) = tx_hash.parse::<B256>() else {
        return Recovery::Refused(format!("transaction hash `{tx_hash}` is unparseable"));
    };
    let provider = match providers.get(&cfg.chain) {
        Ok(p) => p,
        Err(e) => return Recovery::Unavailable(e.to_string()),
    };
    let receipt = match provider.get_transaction_receipt(hash).await {
        Ok(Some(r)) => r,
        Ok(None) => return Recovery::NoReceipt,
        Err(e) => return Recovery::Unavailable(e.to_string()),
    };
    if receipt.transaction_hash != hash {
        return Recovery::Refused("receipt hash differs from the row's hash".to_string());
    }
    if receipt.from != probe.probe.from {
        return Recovery::Refused(format!(
            "receipt sender {:?} is not the probe operator {:?}",
            receipt.from, probe.probe.from
        ));
    }
    if receipt.to != Some(cfg.module) {
        return Recovery::Refused(format!(
            "receipt callee {:?} is not this machine's module {:?}",
            receipt.to, cfg.module
        ));
    }
    match provider.get_transaction_by_hash(hash).await {
        Ok(Some(tx)) if tx.nonce() != probe.probe.nonce => {
            return Recovery::Refused(format!(
                "transaction nonce {} differs from probe nonce {}",
                tx.nonce(),
                probe.probe.nonce
            ));
        }
        Ok(Some(_)) => {}
        Ok(None) => {
            return Recovery::Unavailable(
                "receipt present but the transaction is unreadable".to_string(),
            );
        }
        Err(e) => return Recovery::Unavailable(e.to_string()),
    }
    if !receipt.status() {
        return Recovery::Reverted;
    }
    let Some(block) = block_of(&receipt) else {
        return Recovery::Unavailable("receipt carries no mined block".to_string());
    };
    match BridgeKind::from_id(probe.order.bridge_id) {
        Some(BridgeKind::CctpV2) => {
            recover_cctp(op, probe, cfg, provider, settings, &receipt, block).await
        }
        Some(kind) => Recovery::Unsupported(format!(
            "{} sends are not recovered from a probe row; the row stays pending",
            kind.label()
        )),
        None => Recovery::Refused(format!("unknown bridge id {}", probe.order.bridge_id)),
    }
}

async fn recover_cctp(
    op: &OperationRow,
    probe: &ProbeBridge,
    cfg: &MachineConfig,
    provider: &alloy::providers::DynProvider,
    settings: &Settings,
    receipt: &TransactionReceipt,
    block: u64,
) -> Recovery {
    let order = &probe.order;
    let Some(dest_chain_id) = crate::chain::chain_id_for(&order.dest_chain) else {
        return Recovery::Refused(format!("unknown destination chain `{}`", order.dest_chain));
    };
    let installed = crate::packages::registry::PackageRegistry::new(settings.registry_dir())
        .list(&op.machine)
        .unwrap_or_default();
    let scope =
        super::selection::BridgeScope::read(provider, &cfg.chain, cfg.module, &installed).await;
    let route = probe.cctp_route.clone().or_else(|| {
        metadata::tracking_routes(settings, &op.machine, &scope)
            .ok()?
            .into_iter()
            .find(|r| r.to_chain == dest_chain_id)
    });
    let Some(route) = route else {
        return Recovery::Unavailable(format!(
            "no CCTP route from `{}` to `{}` is installed for machine `{}`",
            cfg.chain, order.dest_chain, op.machine
        ));
    };
    if route.to_chain != dest_chain_id
        || crate::chain::chain_id_for(&cfg.chain) != Some(route.from_chain)
    {
        return Recovery::Refused(format!(
            "persisted route {}→{} does not match `{}`→`{}`",
            route.from_chain, route.to_chain, cfg.chain, order.dest_chain
        ));
    }
    let (Ok(input_token), Ok(amount), Ok(min_out)) = (
        order.input_token.parse::<Address>(),
        order.input_amount.parse::<U256>(),
        order.min_output_amount.parse::<U256>(),
    ) else {
        return Recovery::Refused("persisted order token or amounts are unparseable".to_string());
    };
    // Several identical burns can share one transaction. The lowest log index is
    // this row's; discovery records every other burn under its own row. The
    // burn's own fee decides the floor: a differing persisted floor is noted,
    // never a reason to disown this row's transaction.
    let candidates: Vec<(u64, _)> = receipt
        .inner
        .logs()
        .iter()
        .filter(|log| log.address() == route.source.token_messenger)
        .filter_map(|log| {
            let event = DepositForBurn::decode_log(&log.inner).ok()?.data;
            (event.depositor == cfg.module
                && event.burnToken == input_token
                && event.amount == amount
                && event.destinationDomain == route.destination.domain)
                .then_some((log.log_index.unwrap_or(0), event))
        })
        .collect();
    let exact = candidates
        .iter()
        .position(|(_, event)| amount.saturating_sub(event.maxFee) == min_out);
    let Some((log_index, event)) = exact
        .and_then(|i| candidates.get(i))
        .or_else(|| candidates.first())
    else {
        return Recovery::Refused(format!(
            "no DepositForBurn from module {:?} matching the persisted order ({} of {} to domain {}) in receipt {}",
            cfg.module,
            order.input_amount,
            order.input_token,
            route.destination.domain,
            receipt.transaction_hash
        ));
    };
    let floor_note = (exact.is_none()).then(|| {
        format!(
            "the persisted order floor {} differs from the burn's {} (maxFee {}); the record uses the chain's values",
            min_out,
            amount.saturating_sub(event.maxFee),
            event.maxFee
        )
    });
    let (log_index, event) = (*log_index, event.clone());
    let burn_unix = match provider.get_block_by_number(block.into()).await {
        Ok(Some(b)) => b.header.timestamp as i64,
        Ok(None) => return Recovery::Unavailable(format!("block {block} unreadable")),
        Err(e) => return Recovery::Unavailable(e.to_string()),
    };
    let burn = DiscoveredBurn {
        source_tx: format!("{:?}", receipt.transaction_hash),
        block,
        log_index,
        burn_unix,
        amount,
        burn_token: input_token,
        mint_recipient: Address::from_word(event.mintRecipient),
        destination_domain: event.destinationDomain,
        max_fee: event.maxFee,
        depositor: event.depositor,
    };
    Recovery::Recovered(
        burn.to_pending_with_route(&cfg.chain, &order.dest_chain, Some(route)),
        floor_note,
    )
}

/// One probe row, one pass: recover if the chain allows, persist what was
/// learned, and hand back the canonical record so the caller resolves it in
/// the same cycle. `None` means the row is still not canonical; it was left
/// visible, with its reason updated when something new was learned.
pub(crate) async fn recover_probe_row(
    op: &OperationRow,
    probe: &ProbeBridge,
    store: &Arc<Mutex<IndexerStore>>,
    providers: &Providers,
    settings: &Settings,
    now: i64,
) -> Option<(OperationRow, PendingBridge)> {
    let outcome = recover(op, probe, providers, settings).await;
    let mut updated = op.clone();
    updated.updated_unix = now;
    let mut events = Vec::new();
    let recovered = match outcome {
        Recovery::Recovered(p, note) => {
            updated.status = status::PENDING.to_string();
            updated.reason_code = Some(reason_code::BRIDGE_RECORD_RECOVERED.to_string());
            // The row's reason is the resolver's to overwrite on its next
            // observation; the event below is the durable record of the note.
            updated.reason = Some(format!(
                "bridge record recovered from receipt {} at block {}: the send was interrupted before its record could be written. Settlement is decided on the destination chain.{}",
                op.tx_hash.as_deref().unwrap_or("?"),
                p.sent_block.unwrap_or(0),
                note.as_deref()
                    .map(|n| format!(" Note: {n}."))
                    .unwrap_or_default()
            ));
            updated.remediation = None;
            updated.detail_json = serde_json::to_string(&p).ok()?;
            events.push(EventRow {
                machine: op.machine.clone(),
                block: p.sent_block.unwrap_or(0),
                tx_hash: format!("bridge:{}:sent", op.id),
                log_index: 0,
                kind: "BridgeSent".into(),
                initiator: "agent".into(),
                payload_json: serde_json::json!({
                    "tx_hash": op.tx_hash,
                    "recovered_from_receipt": true,
                    "floor_note": note,
                })
                .to_string(),
                ts_unix: Some(now),
            });
            Some(p)
        }
        Recovery::Reverted => {
            updated.status = status::REVERTED.to_string();
            updated.reason_code = None;
            updated.reason = Some(format!(
                "tx {} reverted on-chain (reconciled after the fact, not observed live): no tokens left the Safe",
                op.tx_hash.as_deref().unwrap_or("?")
            ));
            updated.remediation = None;
            None
        }
        Recovery::NoReceipt => {
            updated.reason_code = Some(reason_code::BRIDGE_RECEIPT_PENDING.to_string());
            updated.reason = Some(format!(
                "broadcast {} has no receipt yet; its bridge record is written once the chain shows one. Not counted in flight until then.",
                op.tx_hash.as_deref().unwrap_or("?")
            ));
            None
        }
        Recovery::Refused(why) => {
            tracing::warn!(op = %op.id, %why, "bridge record recovery refused");
            updated.reason_code = Some(reason_code::BRIDGE_RECOVERY_REFUSED.to_string());
            updated.reason = Some(format!(
                "bridge record recovery refused: {why}. The row stays pending and visible; check the transaction before any manual intervention."
            ));
            None
        }
        Recovery::Unsupported(why) => {
            updated.reason_code = Some(reason_code::BRIDGE_RECOVERY_UNSUPPORTED.to_string());
            updated.reason = Some(format!("bridge record not recovered: {why}"));
            None
        }
        Recovery::Unavailable(why) => {
            tracing::debug!(op = %op.id, %why, "bridge record recovery deferred");
            return None;
        }
    };
    let changed = updated.status != op.status
        || updated.reason_code != op.reason_code
        || updated.reason != op.reason
        || updated.detail_json != op.detail_json;
    if changed {
        match store
            .lock()
            .unwrap()
            .record_bridge_resolution_if_unchanged(op, &updated, &events)
        {
            Ok(true) => {}
            Ok(false) => {
                tracing::debug!(op = %op.id, "bridge row changed underneath recovery; newer row preserved");
                return None;
            }
            Err(e) => {
                tracing::warn!(op = %op.id, error = %e, "could not persist bridge record recovery");
                return None;
            }
        }
    }
    recovered.map(|p| (updated, p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(detail: serde_json::Value, tx_hash: Option<&str>) -> OperationRow {
        OperationRow {
            id: "op".into(),
            machine: "m".into(),
            kind: "bridge".into(),
            status: status::PENDING.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: tx_hash.map(str::to_string),
            detail_json: detail.to_string(),
            created_unix: 1,
            updated_unix: 1,
        }
    }

    fn probe_detail(kind: &str) -> serde_json::Value {
        json!({
            "broadcast_probe": {"from": format!("{:?}", Address::repeat_byte(0xa1)), "chain": "hyperevm", "nonce": 7, "target": "mainnet"},
            "call": {"kind": kind, "order": {
                "bridge_id": 3, "dest_chain": "mainnet", "recipient": null,
                "input_token": format!("{:?}", Address::repeat_byte(0x11)),
                "output_token": format!("{:?}", Address::repeat_byte(0x22)),
                "input_amount": "1000000", "min_output_amount": "1000000"
            }},
            "gas": {"gas_limit": "0x1"}
        })
    }

    #[test]
    fn classifies_probe_canonical_and_unreadable_rows() {
        match classify(&row(probe_detail("bridge"), Some("0x01"))) {
            BridgeRow::Probe(p) => {
                assert_eq!(p.probe.nonce, 7);
                assert_eq!(p.order.bridge_id, 3);
                assert_eq!(p.order.dest_chain, "mainnet");
                assert!(p.cctp_route.is_none());
            }
            _ => panic!("probe shape must classify as Probe"),
        }
        assert!(matches!(
            classify(&row(probe_detail("swap"), None)),
            BridgeRow::Unreadable(why) if why.contains("swap")
        ));
        assert!(matches!(
            classify(&row(json!({"call": "{}"}), None)),
            BridgeRow::Unreadable(_)
        ));
        let canonical_row = row(
            json!({"bridge":"cctp_v2","bridge_id":3,"source_chain":"hyperevm","dest_chain":"mainnet","dest_chain_id":1,
                "input_token":"0x11","output_token":"0x22","input_amount":"1","min_output_amount":"1","output_amount":"1",
                "recipient":"0x33","sent_unix":1,"state":"sent"}),
            None,
        );
        assert!(canonical(&canonical_row).is_some());
        assert!(canonical(&row(probe_detail("bridge"), None)).is_none());
    }

    /// The probe order mirrors what `writes/build.rs` serializes; a field added
    /// to one side without the other must fail here, not in a stranded row.
    #[cfg(feature = "write")]
    #[test]
    fn probe_order_round_trips_the_persisted_bridge_order() {
        let order = crate::writes::build::BridgeOrderArgs {
            bridge_id: 3,
            dest_chain: "mainnet".into(),
            recipient: None,
            input_token: "0x11".into(),
            output_token: "0x22".into(),
            input_amount: "5".into(),
            min_output_amount: "4".into(),
            amounts: Default::default(),
            fill_deadline_offset_s: None,
            cctp_finality: None,
        };
        let value = serde_json::to_value(&order).unwrap();
        let parsed: ProbeOrder = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(parsed.input_amount, "5");
        assert_eq!(parsed.min_output_amount, "4");
        for key in [
            "bridge_id",
            "dest_chain",
            "input_token",
            "output_token",
            "input_amount",
            "min_output_amount",
        ] {
            assert!(value.get(key).is_some(), "{key} left the persisted order");
        }
    }
}
