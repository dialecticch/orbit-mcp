//! What a total says about a transfer whose outcome Orbit doesn't know: it was sent, or may have
//! been, and no transaction is known for it. Read from the saved rows only; nothing here asks a
//! network.

use std::collections::BTreeMap;

use serde::Serialize;

use super::{
    configured_recipient,
    recovery::{self, BridgeRow, ProbeBridge},
};
use crate::{
    indexer::{IndexerStore, store::OperationRow},
    reliability::status,
    settings::Settings,
};

/// The larger one wins when a wallet has several.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferCheck {
    /// Orbit still finds out what became of it.
    Checking,
    /// Orbit couldn't find out by itself.
    NotFound,
    /// Orbit's own record of it, or all of them, can't be read.
    Unknown,
}

/// The summary sentences for the wallets whose row carries a check, one for each kind.
pub(crate) fn sentences(said: &[(String, TransferCheck)]) -> Vec<String> {
    let kinds = [
        TransferCheck::Checking,
        TransferCheck::NotFound,
        TransferCheck::Unknown,
    ];
    let sentence = |kind: TransferCheck| {
        let names = said.iter().filter(|(_, c)| *c == kind);
        let names: Vec<&str> = names.map(|(name, _)| name.as_str()).collect();
        let first = match kind {
            _ if names.is_empty() => return None,
            TransferCheck::Checking => "Orbit is still checking a transfer from or to",
            TransferCheck::NotFound => {
                "Orbit couldn't confirm what happened to a transfer from or to"
            }
            // There may be no transfer at all.
            TransferCheck::Unknown => "Orbit couldn't read all its records of transfers for",
        };
        let names = names.join(", ");
        let last = match kind {
            TransferCheck::Unknown => "",
            _ => " Don't send it again.",
        };
        Some(format!("{first} {names}, so the total may be off.{last}"))
    };
    kinds.into_iter().filter_map(sentence).collect()
}

/// By wallet name, for the wallet a transfer was sent from and a configured one it goes to.
/// A wallet without one isn't named.
pub(crate) fn transfer_checks(
    store: &IndexerStore,
    settings: &Settings,
) -> BTreeMap<String, TransferCheck> {
    let Ok(rows) = store.operations_of_kind("bridge") else {
        let all = settings.machines.keys().cloned();
        return all.map(|name| (name, TransferCheck::Unknown)).collect();
    };
    let mut out = BTreeMap::new();
    let mut say = |name: &str, check: TransferCheck| {
        let said = out.entry(name.to_owned()).or_insert(check);
        *said = check.max(*said);
    };
    for op in &rows {
        let Some(check) = open(op) else { continue };
        match recovery::classify(op) {
            // A rehearsal on a copy moves nothing.
            BridgeRow::Probe(p) if p.probe.target == "dev" => {}
            BridgeRow::Probe(p) => {
                say(&op.machine, check);
                for name in receivers(settings, op, &p) {
                    say(name, check);
                }
            }
            BridgeRow::Unreadable(_) => say(&op.machine, TransferCheck::Unknown),
            // Known by its transaction, and counted on its way.
            BridgeRow::Canonical(_) => {}
        }
    }
    out
}

fn open(op: &OperationRow) -> Option<TransferCheck> {
    if op.tx_hash.is_some() {
        return None;
    }
    match op.status.as_str() {
        status::PENDING | status::SEND_UNCONFIRMED => Some(TransferCheck::Checking),
        status::MANUAL_CHECK_REQUIRED => Some(TransferCheck::NotFound),
        _ => None,
    }
}

/// The configured wallets this transfer goes to (one, unless two names stand for the same wallet).
fn receivers<'a>(settings: &'a Settings, op: &OperationRow, p: &ProbeBridge) -> Vec<&'a str> {
    let Some(dest) = crate::chain::chain_id_for(&p.order.dest_chain) else {
        return Vec::new();
    };
    let to = match p.order.recipient.as_deref().filter(|r| !r.is_empty()) {
        Some(named) => named.parse().ok(),
        None => settings.machines.get(&op.machine).map(|cfg| {
            let token = p.order.input_token.parse().ok();
            configured_recipient(settings, cfg, p.order.bridge_id, token, dest)
        }),
    };
    let Some(to) = to.filter(|a: &alloy::primitives::Address| !a.is_zero()) else {
        return Vec::new();
    };
    settings
        .machines
        .iter()
        .filter(|(_, cfg)| cfg.safe == to && crate::chain::chain_id_for(&cfg.chain) == Some(dest))
        .map(|(name, _)| name.as_str())
        .collect()
}

/// Test only: the saved record of a transfer sent without an answer.
#[cfg(test)]
pub(crate) fn sent_without_an_answer(from: &str, to: &str) -> String {
    let token = |b: u8| alloy::primitives::Address::repeat_byte(b);
    serde_json::json!({
        "broadcast_probe": {"from": token(0x51), "chain": from, "nonce": 7, "target": "mainnet"},
        "call": {"kind": "bridge", "order": {
            "bridge_id": 3, "dest_chain": to, "recipient": null,
            "input_token": token(0x11), "output_token": token(0x12),
            "input_amount": "5", "min_output_amount": "5",
        }},
    })
    .to_string()
}

#[cfg(test)]
#[path = "transfer_check_tests.rs"]
mod tests;
