//! The number (nonce) of an action while an earlier transfer from the same wallet is still open.
//!
//! An open gas transfer or protection payment keeps its number ([`super::nonce_slot`]), so every
//! later action of that wallet on that network would wait behind it. An action may go out at that
//! same number instead: only one of the two can ever go through.
//!
//! - Closing a position, withdrawing and cancelling an order may do so once the transfer was last
//!   sent two minutes ago and the connection used for sending has mined exactly up to its number.
//!   A connection that is down never keeps anybody in a position.
//! - Every other action needs the same proof as a new gas plan ([`super::replace_send`]), and never
//!   takes a protection payment's number.
//!
//! Its fee passes every one signed there by an eighth, or a node that still has the earlier
//! transfer refuses it. What became of the two is decided in `reliability::instead_of`.
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use alloy::network::TransactionBuilder as _;
use alloy::primitives::{Address, B256};
use alloy::providers::Provider;
use alloy::rpc::types::TransactionRequest;
use serde_json::{Value, json};

use super::{guardian_funding, nonce_slot, replace_send};
use crate::error::{Error, Result};
use crate::indexer::store::{IndexerStore, OperationRow};
use crate::reliability::{NONCE_UNCONSUMED_CONFIRM_S, first_send};
use crate::settings::Settings;

const PAYMENT: &str = "guardian-funding:";
const TOO_SOON: &str = "An earlier transfer from this wallet was sent less than two minutes ago and may still go through first. Nothing was sent. Try again with the SAME idempotency_key in two minutes: this action can then take its place.";
const UNREADABLE: &str =
    "Orbit could not check its other sends from this wallet; nothing was sent.";
const FEE_TOO_LOW: &str = "To take the place of the earlier transfer from this wallet, this action needs a higher network fee than its approved limit allows. Nothing was sent.";
const FEE_REFUSED: &str = "The network still has another transaction at this place that pays more, so it refused this one. Nothing was sent. Ask again with the SAME idempotency_key: Orbit then offers twice the fee, once.";
const FEE_REFUSED_AGAIN: &str = "The network refused this action again, also at twice the fee: the transaction that is still waiting pays more. Nothing was sent. Tell the user. It stays blocked until that transaction goes through or the network drops it; asking again later with the SAME idempotency_key is safe.";
/// On a recorded fee: the network refused it as too low; it was the one try at twice the fee.
const REFUSED: &str = "refused";
const DOUBLED: &str = "doubled";
/// `ledger` reason code of an action whose fee the network refused.
pub(crate) const FEE_REFUSED_CODE: &str = "network_fee_too_low";
/// What the person is told with the action's result.
pub(crate) const NOTE: &str = "An earlier transfer from this wallet was still open. This action was sent in its place, so only one of the two can go through. If the action goes through, the earlier transfer won't: prepare it again if you still need it.";

/// The number an action takes over, and what that asks of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Taken {
    pub nonce: u64,
    /// The ledger rows of the transfers that hold it.
    pub rows: Vec<String>,
    /// Every version of them that was signed.
    pub hashes: Vec<B256>,
    /// The protection payment among them, by the plan that stands for it now.
    pub payment: Option<B256>,
    /// The least fee cap and tip.
    least: (u128, u128),
    /// Twice a fee the network refused was tried, now or earlier. Every request after that pays an
    /// eighth more than the last one.
    doubled: bool,
}

/// Whether an action may take the number on the lighter condition. Orbit's own classification from
/// the signed package decides, never the agent's word. A position that can't be read doesn't
/// matter here: only one of the two sends can go through either way.
pub(crate) fn is_way_out(classification: Option<&str>, summary_json: &str) -> bool {
    classification == Some("exit")
        || classification == Some("neutral")
            && crate::onboard::corridor::action_from_summary(summary_json).is_some_and(|action| {
                let verb = action.split('.').nth(1).unwrap_or(&action);
                matches!(verb, "cancel_order" | "cancel_order_by_oid")
            })
}

fn eighth_more(fee: u128) -> u128 {
    fee.saturating_mul(9).div_ceil(8)
}

fn unreadable<E>(_: E) -> Error {
    Error::Config(UNREADABLE.into())
}

/// The fee an action that took a number was signed with.
fn recorded_fee(fee: &Value) -> (u128, u128) {
    let read = |name: &str| {
        fee[name]
            .as_str()
            .and_then(|v| v.parse().ok())
            .unwrap_or_default()
    };
    (read("cap"), read("tip"))
}

/// The row of an action whose fee the network called too low: it took none of it, so nothing was
/// sent. Its hash stays on the row all the same.
pub(crate) fn fee_refused(detail_json: &str) -> Option<String> {
    let mut detail: Value = serde_json::from_str(detail_json).ok()?;
    let fee = detail
        .get_mut("broadcast_probe")?
        .get_mut(first_send::FEE)?
        .as_object_mut()?;
    fee.insert(REFUSED.into(), true.into());
    Some(detail.to_string())
}

/// The network's answer that something at this number already pays more. Only an answer counts.
pub(crate) fn is_fee_refusal(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    (lower.contains("error response") || lower.contains("error code"))
        && matches!(
            super::cancel::classify_reply(text),
            super::cancel::Reply::Outpriced
        )
}

/// The number `key`'s action takes over from open transfers of this wallet. `None`: it is numbered
/// as usual, and refused there if something else holds the number. Asked under both send locks,
/// before every send, repeats included. Without such a transfer nothing is read from the network.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn for_action(
    store: &Arc<Mutex<IndexerStore>>,
    settings: &Settings,
    provider: &impl Provider,
    operator: Address,
    chain: &str,
    key: &str,
    way_out: bool,
) -> Result<Option<Taken>> {
    let open: Vec<(OperationRow, u64)> = {
        let store = store.lock().map_err(unreadable)?;
        let rows = store.pending_operations().map_err(unreadable)?;
        rows.into_iter()
            .filter(|row| row.id != key)
            .filter_map(|row| {
                let (from, on, nonce) = nonce_slot::slot(&row)?;
                (from == operator && on == chain).then_some((row, nonce))
            })
            .collect()
    };
    let transfer =
        |row: &OperationRow| replace_send::is_gas(&row.id) || row.id.starts_with(PAYMENT);
    if !open.iter().any(|(row, _)| transfer(row)) {
        return Ok(None);
    }
    let nonce = provider
        .get_transaction_count(operator)
        .await
        .map_err(|e| Error::Rpc(format!("get_transaction_count({operator:?}): {e}")))?;
    let open: Vec<_> = open.into_iter().filter(|(_, n)| *n >= nonce).collect();
    // Anything else that is open keeps its own rule.
    if open.is_empty() || !open.iter().all(|(row, n)| *n == nonce && transfer(row)) {
        return Ok(None);
    }

    let state = settings.state_dir();
    let mut taken = Taken {
        nonce,
        rows: open.iter().map(|(row, _)| row.id.clone()).collect(),
        hashes: Vec::new(),
        payment: None,
        least: (0, 0),
        doubled: false,
    };
    let mut last_sent = i64::MIN;
    let mut doubled = false;
    let mut pay = |fee: (u128, u128)| {
        taken.least.0 = taken.least.0.max(eighth_more(fee.0));
        taken.least.1 = taken.least.1.max(eighth_more(fee.1));
    };
    let gas = {
        let store = store.lock().map_err(unreadable)?;
        // What earlier actions signed at this number, this one's own earlier sends included.
        for row in store.probe_operations().map_err(unreadable)? {
            let Some(sent) = first_send::recorded(&row.detail_json)
                .filter(|s| s.from == operator && s.chain == chain && s.nonce == nonce)
            else {
                continue;
            };
            let Some(fee) = sent.fee else { continue };
            let (cap, tip) = recorded_fee(&fee);
            // Orbit doesn't know what the network compared it with: one try at twice the fee.
            if row.id == key && fee[REFUSED] == true && fee[DOUBLED] != true {
                pay((cap.saturating_mul(2), tip.saturating_mul(2)));
                doubled = true;
            } else {
                pay((cap, tip));
                // Stays set, or every other request would double again.
                doubled |= row.id == key && fee[DOUBLED] == true;
            }
        }
        replace_send::open_transfers(&store, &state, operator, chain, nonce, |row| {
            row.id == key || row.id.starts_with(PAYMENT)
        })
        .map_err(Error::Config)?
    };
    taken.doubled = doubled;
    let payments: Vec<B256> = open
        .iter()
        .filter_map(|(row, _)| row.id.strip_prefix(PAYMENT)?.parse().ok())
        .collect();
    if !payments.is_empty() && !way_out {
        return Ok(None);
    }
    // A gas transfer whose saved send can't be read keeps its number.
    if gas.is_none() && open.iter().any(|(row, _)| replace_send::is_gas(&row.id)) {
        return Ok(None);
    }
    for transfer in gas.iter().flatten() {
        pay((transfer.gas_price, transfer.gas_price));
        last_sent = last_sent.max(transfer.last_sent);
        taken.hashes.push(transfer.hash);
    }
    for id in payments {
        let payment = guardian_funding::open_payment(&state, id).map_err(Error::Config)?;
        if payment.nonce != nonce {
            return Ok(None);
        }
        pay((payment.max_fee, payment.tip));
        // Once it gave way it isn't sent any more: only what was signed before counts.
        if !payment.gave_way {
            last_sent = last_sent.max(payment.last_sent);
        }
        taken.hashes.extend(payment.hashes);
        taken.payment = Some(payment.plan_id);
    }
    let gone = if way_out {
        if chrono::Utc::now().timestamp().saturating_sub(last_sent) < NONCE_UNCONSUMED_CONFIRM_S {
            return Err(Error::Config(TOO_SOON.into()));
        }
        true
    } else {
        let chain_id = crate::chain::chain_id_for(chain);
        match (chain_id, &gas) {
            (Some(chain_id), Some(gas)) => {
                replace_send::may_be_replaced(settings, chain, chain_id, operator, nonce, gas)
                    .await
                    .is_ok()
            }
            _ => false,
        }
    };
    Ok(gone.then_some(taken))
}

impl Taken {
    /// Sets the fee the action signs with, and notes it with its gas figures.
    pub(crate) async fn price(
        &self,
        provider: &impl Provider,
        tx: &mut TransactionRequest,
        gas_json: &mut Value,
    ) -> Result<()> {
        let (least_cap, least_tip) = self.least;
        // A protection step signs at the price its owner approved, never above it.
        if let Some(price) = tx.gas_price {
            if price < least_cap.max(least_tip) {
                return Err(Error::Config(FEE_TOO_LOW.into()));
            }
            self.note_fee(gas_json, price, price);
            return Ok(());
        }
        let now = provider
            .estimate_eip1559_fees()
            .await
            .map_err(|e| Error::Rpc(format!("network fee unavailable: {e}. NOTHING WAS SENT.")))?;
        let tip = now.max_priority_fee_per_gas.max(least_tip);
        // The cap also leaves room for the tip on top of today's base fee.
        let cap = now
            .max_fee_per_gas
            .saturating_sub(now.max_priority_fee_per_gas)
            .saturating_add(tip)
            .max(least_cap);
        tx.set_max_fee_per_gas(cap);
        tx.set_max_priority_fee_per_gas(tip);
        self.note_fee(gas_json, cap, tip);
        Ok(())
    }

    fn note_fee(&self, gas_json: &mut Value, cap: u128, tip: u128) {
        gas_json[first_send::FEE] =
            json!({"cap": cap.to_string(), "tip": tip.to_string(), DOUBLED: self.doubled});
    }

    /// What the caller is told when the network refused its fee.
    pub(crate) fn refusal(&self) -> &'static str {
        if self.doubled {
            FEE_REFUSED_AGAIN
        } else {
            FEE_REFUSED
        }
    }

    /// What has to be written down once the action is signed and before its signature is handed on.
    pub(crate) fn gives_way(&self, state: PathBuf, key: &str) -> GivesWay {
        GivesWay {
            state,
            payment: self.payment,
            row: key.into(),
        }
    }
}

/// Ends the payment whose number an action takes: from here on it is never sent again.
pub(crate) struct GivesWay {
    state: PathBuf,
    payment: Option<B256>,
    row: String,
}

impl GivesWay {
    /// False: it couldn't be written, so the action isn't sent.
    pub(crate) fn note(&self, hash: B256) -> bool {
        let Some(id) = self.payment else { return true };
        let state: &Path = &self.state;
        match guardian_funding::give_way(state, id, hash, &self.row) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(op = %self.row, %error, "a protection payment could not give way; nothing is sent");
                false
            }
        }
    }
}
