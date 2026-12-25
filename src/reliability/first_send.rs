//! The number (nonce) of a send whose answer was lost, kept for its idempotency key.
//!
//! `never_broadcast` says that the network showed no trace of the send, not that it can never
//! arrive: a transaction another node held may still be mined. Only its number excludes it. So a
//! retry under the same key goes out at that number or not at all (`writes::same_number`), and
//! the number stays on the row through every later refusal of the same key.
use std::collections::BTreeMap;

use alloy::primitives::{Address, B256};
use alloy::providers::Provider;
use serde_json::{Value, json};

use super::instead_of::{CLOSES, INSTEAD_OF, WAY_OUT};
use super::{CALLER_KINDS, NONCE_UNCONSUMED_CONFIRM_S, status as st};
use crate::indexer::store::{OperationRow, SpendRow};

/// Where a refused attempt's detail keeps the first send's number.
const KEPT: &str = "first_send";
/// In a `broadcast_probe`: nothing was signed for it.
pub(crate) const NOT_SIGNED: &str = "not_signed";
/// In a `broadcast_probe`: an earlier send of this key may still arrive at the same number.
pub(crate) const RESENT: &str = "resent";
/// In a `broadcast_probe` (and in [`KEPT`]): the hash of every send signed at this number, saved
/// before it left. Rows from before it was saved have none.
pub(crate) const HASHES: &str = "signed_hashes";
/// In a `broadcast_probe` (and in [`KEPT`]): the fee cap and tip of a send that took a number.
pub(crate) const FEE: &str = "fee";
/// In a `broadcast_probe`: which of its hashes was mined, and in which block.
const MINED: &str = "mined_hash";
const MINED_BLOCK: &str = "mined_block";
/// What a HyperCore order's send sent (`pipeline::note_lost_answer_order`).
const ORDER_SENT: &str = "core_order_sent";
/// On a row whose first send can't arrive any more: another transaction used its number for good.
pub(super) const NUMBER_USED: &str = "number_used_for_good";
/// On a `rpc_unavailable` row that was written over no earlier send. A send first writes its row
/// with its number (`writes::execute`), so without one nothing was signed.
pub(super) const NOTHING_SIGNED: &str = "nothing_signed";
/// In a `broadcast_probe` (and in [`KEPT`]): the network refused the newest signed version for want
/// of gas. After a top-up any connection it reached could still let it through, and the action may
/// go out again at its number at once.
pub(crate) const GAS_REFUSED: &str = "gas_refused";
/// The amount that stopped counting when the send was given up: counted again if it arrives.
pub(crate) const RELEASED: &str = "released";
/// In a `broadcast_probe` (and in [`KEPT`]): [`FirstSend::amounts`].
pub(crate) const AMOUNTS: &str = "amounts";
/// The amount counts again for now, because the wallet's number couldn't be read.
const COUNTED: &str = "counted_unread";
/// In a `broadcast_probe`: since when its number reads as used without its own receipt.
const TAKEN_SINCE: &str = "taken_since";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FirstSend {
    pub from: Address,
    pub chain: String,
    pub nonce: u64,
    pub hashes: Vec<B256>,
    pub released: Option<SpendRow>,
    /// The amount of each version signed before the newest one: whichever is mined counts with its
    /// own.
    pub amounts: BTreeMap<B256, SpendRow>,
    pub counted: bool,
    pub taken_since: Option<i64>,
    /// The earlier transfers it competes with for its number ([`super::instead_of`]).
    pub instead_of: Vec<B256>,
    /// Whether the action closes or withdraws ([`super::instead_of::CLOSES`]).
    pub closes: bool,
    /// Whether it may be sent again before the number is used for good
    /// ([`super::instead_of::WAY_OUT`]).
    pub way_out: bool,
    /// The fee it was signed with when it took a number (`writes::take_number`).
    pub fee: Option<Value>,
    /// [`GAS_REFUSED`].
    pub gas_refused: bool,
}

impl FirstSend {
    /// The amounts to keep once another version is signed: what was given back with the newest one
    /// so far belongs to every version that has none yet.
    #[cfg(feature = "write")]
    pub(crate) fn amounts_so_far(&self) -> BTreeMap<B256, SpendRow> {
        let mut all = self.amounts.clone();
        if let Some(released) = &self.released {
            for hash in &self.hashes {
                all.entry(*hash).or_insert_with(|| released.clone());
            }
        }
        all
    }

    /// What counts when `hash` was mined.
    pub(crate) fn amount_of(&self, hash: Option<B256>) -> Option<&SpendRow> {
        hash.and_then(|h| self.amounts.get(&h))
            .or(self.released.as_ref())
    }

    pub(super) fn json(&self) -> Value {
        let mut v = json!({"from": format!("{:?}", self.from), "chain": self.chain,
            "nonce": self.nonce, "target": "mainnet", HASHES: self.hashes});
        if let Some(released) = &self.released {
            v[RELEASED] = json!(released);
        }
        if !self.amounts.is_empty() {
            v[AMOUNTS] = json!(self.amounts);
        }
        if self.counted {
            v[COUNTED] = json!(true);
        }
        if let Some(since) = self.taken_since {
            v[TAKEN_SINCE] = json!(since);
        }
        if !self.instead_of.is_empty() {
            v[INSTEAD_OF] = json!(self.instead_of);
        }
        if self.closes {
            v[CLOSES] = json!(true);
        }
        if self.way_out {
            v[WAY_OUT] = json!(true);
        }
        if let Some(fee) = &self.fee {
            v[FEE] = fee.clone();
        }
        if self.gas_refused {
            v[GAS_REFUSED] = json!(true);
        }
        v
    }
}

/// A send of a row that was mined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Landed {
    pub hash: B256,
    pub success: bool,
    pub block: Option<u64>,
}

fn hashes(v: &Value) -> Vec<B256> {
    v[HASHES]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| h.as_str()?.parse().ok())
        .collect()
}

/// The hashes signed for this row's number so far.
pub(crate) fn signed_hashes(detail_json: &str) -> Vec<B256> {
    serde_json::from_str::<Value>(detail_json)
        .map(|d| hashes(&d["broadcast_probe"]))
        .unwrap_or_default()
}

/// Every hash signed for this row, its first versions included.
#[cfg(feature = "write")]
pub(crate) fn all_hashes(op: &OperationRow) -> Vec<B256> {
    let detail: Value = serde_json::from_str(&op.detail_json).unwrap_or_default();
    let mut all = hashes(&detail[KEPT]);
    let own = op.tx_hash.as_deref().and_then(|h| h.parse().ok());
    for hash in hashes(&detail["broadcast_probe"]).into_iter().chain(own) {
        if !all.contains(&hash) {
            all.push(hash);
        }
    }
    all
}

/// Whether `hash` was signed for this open row, whose column doesn't name a transaction yet.
pub(crate) fn signed(op: &OperationRow, hash: B256) -> bool {
    op.tx_hash.is_none()
        && !decided(&op.status)
        && serde_json::from_str::<Value>(&op.detail_json).is_ok_and(|d| {
            hashes(&d["broadcast_probe"]).contains(&hash) || hashes(&d[KEPT]).contains(&hash)
        })
}

/// `detail_json` with `hash` among the hashes of its `broadcast_probe`. `None` without one.
#[cfg(feature = "write")]
pub(crate) fn with_hash(detail_json: &str, hash: B256) -> Option<String> {
    let mut detail: Value = serde_json::from_str(detail_json).ok()?;
    let probe = detail.get_mut("broadcast_probe")?.as_object_mut()?;
    let mut all = hashes(&Value::Object(probe.clone()));
    if !all.contains(&hash) {
        all.push(hash);
    }
    probe.insert(HASHES.into(), json!(all));
    Some(detail.to_string())
}

fn slot(v: &Value) -> Option<FirstSend> {
    Some(FirstSend {
        from: v.get("from")?.as_str()?.parse().ok()?,
        chain: v.get("chain")?.as_str()?.to_string(),
        nonce: v.get("nonce")?.as_u64()?,
        hashes: hashes(v),
        released: serde_json::from_value(v[RELEASED].clone()).ok(),
        amounts: serde_json::from_value(v[AMOUNTS].clone()).unwrap_or_default(),
        counted: v[COUNTED] == true,
        taken_since: v[TAKEN_SINCE].as_i64(),
        instead_of: super::instead_of::hashes(v),
        closes: v[CLOSES] == true,
        way_out: v[WAY_OUT] == true,
        fee: v.get(FEE).filter(|f| f.is_object()).cloned(),
        gas_refused: v[GAS_REFUSED] == true,
    })
}

/// Statuses that settle what became of the send: found, replaced, or a person's word.
fn decided(status: &str) -> bool {
    matches!(
        status,
        st::EXECUTED
            | st::REVERTED
            | st::REFUNDED
            | st::EXECUTED_ATTESTED
            | st::NOT_EXECUTED_ATTESTED
            | st::CANCELLED
            | st::NOT_ON_CHAIN
            | st::DEV_COMPLETED
    )
}

/// A person recorded it as not sent, and Orbit still watches its number: until something else has
/// used that number for good, it can arrive (`reliability::watch_dropped_slots`).
fn still_watched(status: &str, detail: &Value) -> bool {
    status == st::NOT_EXECUTED_ATTESTED && detail["attestation"]["watch_slot"] == true
}

/// [`still_watched`] for a row.
#[cfg(feature = "write")]
pub(crate) fn recorded_not_sent(op: &OperationRow) -> bool {
    serde_json::from_str(&op.detail_json).is_ok_and(|detail| still_watched(&op.status, &detail))
}

fn saved(status: &str, detail: &Value) -> Option<FirstSend> {
    if decided(status) && !still_watched(status, detail) {
        return None;
    }
    if let Some(kept) = detail.get(KEPT) {
        return slot(kept);
    }
    let probe = detail.get("broadcast_probe")?;
    if probe.get("target").and_then(Value::as_str) == Some("dev") || probe[NOT_SIGNED] == true {
        return None;
    }
    slot(probe)
}

/// The send recorded in `detail_json`, whatever became of it.
pub(crate) fn recorded(detail_json: &str) -> Option<FirstSend> {
    let detail: Value = serde_json::from_str(detail_json).ok()?;
    slot(detail.get(KEPT).or_else(|| detail.get("broadcast_probe"))?)
}

/// The earlier send of this row's key that may still arrive. `None` when nothing was signed or
/// its outcome is settled.
pub(crate) fn of(op: &OperationRow) -> Option<FirstSend> {
    let detail: Value = serde_json::from_str(&op.detail_json).ok()?;
    // Rows from before `not_signed` say it with their reason code only.
    if op.status == st::NEVER_BROADCAST
        && detail["broadcast_probe"][RESENT] != true
        && detail["broadcast_probe"][GAS_REFUSED] != true
        && detail.get(KEPT).is_none()
        && matches!(
            op.reason_code.as_deref(),
            Some(
                "send_refused_by_hook"
                    | "send_not_attempted"
                    | super::reason_code::OPERATOR_GAS_SHORT
            )
        )
    {
        return None;
    }
    saved(&op.status, &detail)
}

/// Whether this row's send went out at a number an earlier send of its key may still take.
pub(crate) fn is_resent(op: &OperationRow) -> bool {
    serde_json::from_str::<Value>(&op.detail_json)
        .is_ok_and(|d| d["broadcast_probe"][RESENT] == true)
}

/// `detail` for a row of `kind` that becomes `status`: a refusal of a later attempt carries the
/// number of the send before it. `previous` is the stored row's status and detail.
pub(crate) fn keep(
    previous: Option<(&str, &str)>,
    kind: &str,
    status: &str,
    detail: String,
) -> String {
    let detail = keep_order(previous, kind, detail);
    let refused =
        super::never_reached_chain(status) || matches!(status, st::RPC_UNAVAILABLE | st::SETTLED);
    if !refused || !CALLER_KINDS.contains(&kind) {
        return detail;
    }
    let Some(first) = previous
        .and_then(|(status, detail)| saved(status, &serde_json::from_str::<Value>(detail).ok()?))
    else {
        return keep_proof(previous, status, detail);
    };
    match serde_json::from_str::<Value>(&detail) {
        Ok(Value::Object(mut map))
            if !map.contains_key("broadcast_probe") && !map.contains_key(KEPT) =>
        {
            map.insert(KEPT.into(), first.json());
            Value::Object(map).to_string()
        }
        _ => detail,
    }
}

/// What shows that nothing of this key can arrive, on a refused row without an earlier send that
/// could: `super::not_sent` reads it.
fn keep_proof(previous: Option<(&str, &str)>, status: &str, detail: String) -> String {
    let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(&detail) else {
        return detail;
    };
    if map.contains_key("broadcast_probe") || map.contains_key(KEPT) {
        return detail;
    }
    let old = previous.map(|(status, detail)| {
        let detail = serde_json::from_str::<Value>(detail).unwrap_or_default();
        (status, detail)
    });
    let mut changed = false;
    if old.as_ref().is_some_and(|(_, d)| d[NUMBER_USED] == true) {
        changed |= map.insert(NUMBER_USED.into(), json!(true)).is_none();
    }
    // Over a plain `rpc_unavailable`, which can't show it, it isn't shown now either.
    let unsigned = match &old {
        None => true,
        Some((st::RPC_UNAVAILABLE, d)) => d[NOTHING_SIGNED] == true,
        Some((st::NEVER_BROADCAST, d)) => d["broadcast_probe"][NOT_SIGNED] == true,
        Some((before, _)) => super::never_reached_chain(before),
    };
    if status == st::RPC_UNAVAILABLE && unsigned {
        changed |= map.insert(NOTHING_SIGNED.into(), json!(true)).is_none();
    }
    if changed {
        Value::Object(map).to_string()
    } else {
        detail
    }
}

/// While the first send can still arrive, its row keeps what order it sent: the check for orders
/// Orbit didn't send knows a late one by it (`hl_monitor::late_sends`).
fn keep_order(previous: Option<(&str, &str)>, kind: &str, detail: String) -> String {
    let sent = || {
        let (status, old) = previous?;
        let old: Value = serde_json::from_str(old).ok()?;
        saved(status, &old)?;
        old.get(ORDER_SENT).cloned()
    };
    if !CALLER_KINDS.contains(&kind) {
        return detail;
    }
    let Some(sent) = sent() else { return detail };
    match serde_json::from_str::<Value>(&detail) {
        Ok(Value::Object(mut map)) if !map.contains_key(ORDER_SENT) => {
            map.insert(ORDER_SENT.into(), sent);
            Value::Object(map).to_string()
        }
        _ => detail,
    }
}

/// The row's detail as an open send at `first`'s number again, or as the one that `landed`.
pub(crate) fn reopened(detail_json: &str, first: &FirstSend, landed: Option<Landed>) -> String {
    let mut detail = match serde_json::from_str::<Value>(detail_json) {
        Ok(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    detail.remove(KEPT);
    detail.insert("broadcast_probe".into(), first.json());
    let detail = Value::Object(detail).to_string();
    landed
        .and_then(|landed| with_mined(&detail, landed))
        .unwrap_or(detail)
}

/// The mined send among `hashes`, and whether it succeeded. `Ok(None)`: none has a receipt.
/// `Err`: a receipt couldn't be read.
pub(crate) async fn mined_among(
    provider: &impl Provider,
    hashes: &[B256],
) -> Result<Option<Landed>, ()> {
    for hash in hashes {
        let receipt = provider
            .get_transaction_receipt(*hash)
            .await
            .map_err(|_| ())?;
        if let Some(r) = receipt.filter(|r| r.transaction_hash == *hash && r.block_hash.is_some()) {
            return Ok(Some(Landed {
                hash: *hash,
                success: r.status(),
                block: r.block_number,
            }));
        }
    }
    Ok(None)
}

/// [`mined_among`] the hashes saved for this row, with the row's detail naming the one found.
pub(crate) async fn mined(
    provider: &impl Provider,
    op: &OperationRow,
) -> Result<Option<(B256, bool, String)>, ()> {
    let Some(landed) = mined_among(provider, &signed_hashes(&op.detail_json)).await? else {
        return Ok(None);
    };
    let detail = with_mined(&op.detail_json, landed).ok_or(())?;
    Ok(Some((landed.hash, landed.success, detail)))
}

/// `detail_json` with the mined send named in its `broadcast_probe`.
fn with_mined(detail_json: &str, landed: Landed) -> Option<String> {
    let mut detail: Value = serde_json::from_str(detail_json).ok()?;
    let probe = detail.get_mut("broadcast_probe")?.as_object_mut()?;
    probe.insert(MINED.into(), json!(landed.hash));
    probe.insert(MINED_BLOCK.into(), json!(landed.block));
    Some(detail.to_string())
}

/// The block of the send [`mined`] found.
#[cfg(feature = "write")]
pub(crate) fn mined_block(detail_json: &str) -> Option<u64> {
    let detail: Value = serde_json::from_str(detail_json).ok()?;
    detail["broadcast_probe"][MINED_BLOCK].as_u64()
}

/// The hash [`mined`] found, for the row's own column.
pub(crate) fn mined_hash(detail_json: &str) -> Option<String> {
    let detail: Value = serde_json::from_str(detail_json).ok()?;
    Some(detail["broadcast_probe"][MINED].as_str()?.to_string())
}

/// An older version of the send was mined: its own amount counts instead of the newest one's.
pub(crate) fn count_the_mined_version(
    store: &crate::indexer::IndexerStore,
    machine: &str,
    op_id: &str,
    detail_json: &str,
    now: i64,
) -> crate::error::Result<()> {
    let mined = mined_hash(detail_json).and_then(|h| h.parse::<B256>().ok());
    let Some(amount) =
        mined.and_then(|h| recorded(detail_json).and_then(|sent| sent.amounts.get(&h).cloned()))
    else {
        return Ok(());
    };
    store.release_spend(machine, op_id, now)?;
    store.record_spend(&SpendRow {
        ts_unix: now,
        ..amount
    })
}

/// `detail_json` with what is known about its first send now `first`, where it was kept before.
pub(crate) fn updated(detail_json: &str, first: &FirstSend) -> Option<String> {
    let mut detail: Value = serde_json::from_str(detail_json).ok()?;
    if detail.get(KEPT).is_some() {
        detail[KEPT] = first.json();
    } else {
        let mut probe = first.json();
        if detail["broadcast_probe"][RESENT] == true {
            probe[RESENT] = json!(true);
        }
        *detail.get_mut("broadcast_probe")? = probe;
    }
    Some(detail.to_string())
}

/// `detail_json` once another transaction used the number for good: the first send can't arrive any more.
pub(crate) fn over(detail_json: &str) -> Option<String> {
    let mut detail: Value = serde_json::from_str(detail_json).ok()?;
    detail.as_object_mut()?.remove(KEPT);
    detail[NUMBER_USED] = json!(true);
    // Also on a row that only kept the number: a detail without a probe would get it back.
    let probe = detail
        .as_object_mut()?
        .entry("broadcast_probe")
        .or_insert_with(|| json!({}));
    probe[NOT_SIGNED] = json!(true);
    probe.as_object_mut()?.remove(RESENT);
    Some(detail.to_string())
}

/// `detail_json` of a signed send that the network refused for want of gas ([`GAS_REFUSED`]).
#[cfg(feature = "write")]
pub(crate) fn gas_refused(detail_json: &str) -> Option<String> {
    let mut detail: Value = serde_json::from_str(detail_json).ok()?;
    let probe = detail.get_mut("broadcast_probe")?.as_object_mut()?;
    probe.insert(GAS_REFUSED.into(), json!(true));
    Some(detail.to_string())
}

/// Gives back the amount held for an attempt that failed. With `noted`, the attempt wrote the row,
/// and a signed send on it may still arrive: the amount is noted there in the same step, or this
/// fails and it stays held. Only a row that shows nothing was signed needs no note.
#[cfg(feature = "write")]
pub(crate) fn give_back(
    store: &crate::indexer::IndexerStore,
    machine: &str,
    op_id: &str,
    noted: bool,
) -> crate::error::Result<()> {
    store.atomically(|s| match s.take_policy_reservation(machine, op_id)? {
        Some(released) if noted => {
            let op = s.get_operation(op_id)?;
            if op.as_ref().is_some_and(shows_nothing_signed) || note_released(s, op_id, released)? {
                return Ok(());
            }
            Err(crate::error::Error::Internal(eyre::eyre!(
                "the amount couldn't be noted on its send, so it stays held"
            )))
        }
        _ => Ok(()),
    })
}

/// A signed send without a hash of its own: a released amount belongs on it.
pub(super) fn may_still_count(store: &crate::indexer::IndexerStore, op_id: &str) -> bool {
    store.get_operation(op_id).ok().flatten().is_some_and(|op| {
        op.tx_hash.is_none() && recorded(&op.detail_json).is_some() && !shows_nothing_signed(&op)
    })
}

/// The row's own record says that nothing was signed for the network.
fn shows_nothing_signed(op: &OperationRow) -> bool {
    op.tx_hash.is_none()
        && serde_json::from_str::<Value>(&op.detail_json).is_ok_and(|detail| {
            let probe = &detail["broadcast_probe"];
            detail.get(KEPT).is_none() && (probe[NOT_SIGNED] == true || probe["target"] == "dev")
        })
}

/// The amount given back with a send that was given up is noted on its row, so it can count again.
/// `false`: there was no such send to note it on, or the row changed meanwhile.
pub(crate) fn note_released(
    store: &crate::indexer::IndexerStore,
    op_id: &str,
    released: SpendRow,
) -> crate::error::Result<bool> {
    match store.get_operation(op_id)? {
        Some(op) => note_on(store, &op, released),
        None => Ok(false),
    }
}

/// [`note_released`] on the row as it was read.
pub(crate) fn note_on(
    store: &crate::indexer::IndexerStore,
    op: &OperationRow,
    released: SpendRow,
) -> crate::error::Result<bool> {
    let Ok(mut detail) = serde_json::from_str::<Value>(&op.detail_json) else {
        return Ok(false);
    };
    if op.tx_hash.is_some() || saved(&op.status, &detail).is_none() {
        return Ok(false);
    }
    let at = if detail.get(KEPT).is_some() {
        KEPT
    } else {
        "broadcast_probe"
    };
    detail[at][RELEASED] = json!(released);
    let new = OperationRow {
        detail_json: detail.to_string(),
        ..op.clone()
    };
    store.replace_operation_if_unchanged(op, &new)
}

/// A second send at the first one's number, with no receipt of its own. Once the number is used
/// (twice, [`NONCE_UNCONSUMED_CONFIRM_S`] apart), something else went out there, most likely the
/// first send: a person or the agent checks, and nothing is sent again. `None`: keep waiting, or
/// not such a row.
pub(crate) async fn lost_to_first(
    provider: &crate::chain::RootProvider,
    op: &OperationRow,
    hash: B256,
    now: i64,
) -> Option<(&'static str, Option<String>, Option<String>)> {
    let mut detail: Value = serde_json::from_str(&op.detail_json).ok()?;
    if detail["broadcast_probe"][RESENT] != true {
        return None;
    }
    let sent = slot(&detail["broadcast_probe"])?;
    if provider.get_transaction_count(sent.from).await.ok()? <= sent.nonce {
        return None;
    }
    // The first send's own hash, when it was saved, says that it went through.
    if let Some((hash, success, detail)) = mined(provider, op).await.ok()? {
        return super::broadcast_verdict(&hash.to_string(), Some(success))
            .map(|(status, reason, _)| (status, reason, Some(detail)));
    }
    let Some(since) = detail["broadcast_probe"][TAKEN_SINCE].as_i64() else {
        detail["broadcast_probe"][TAKEN_SINCE] = json!(now);
        return Some((
            st::PENDING,
            Some(format!(
                "nonce {} is used, but this send has no receipt yet. Checking again.",
                sent.nonce
            )),
            Some(detail.to_string()),
        ));
    };
    if now - since < NONCE_UNCONSUMED_CONFIRM_S {
        return None;
    }
    match provider.get_transaction_receipt(hash).await {
        Ok(Some(r)) => super::broadcast_verdict(&hash.to_string(), Some(r.status())),
        Ok(None) => Some((
            st::MANUAL_CHECK_REQUIRED,
            Some(format!(
                "This action was sent twice at nonce {}, so only one could go through, and this one didn't: the first send most likely did. Check the wallet's transaction at that nonce. Don't send the action again before that.",
                sent.nonce
            )),
            None,
        )),
        Err(_) => None,
    }
}
