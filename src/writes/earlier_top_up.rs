//! A top-up of the protection wallet out of a Safe, while an earlier one of the same Safe, network
//! and agent wallet got no answer and may still arrive.
//!
//! Every plan has its own operation key, so the rule for a retry under the same key
//! ([`super::same_number`]) doesn't see the earlier top-up. The same rule holds across keys here:
//!
//! - the earlier one's number is unused: the new one goes out at that number, so only one of the
//!   two can go through;
//! - it arrived: this attempt sends nothing, because its plan was made without that money. The
//!   next plan reads the balance again, and nothing is held any more;
//! - another transaction used the number for good, Orbit's or not, and nothing signed for the
//!   earlier one is mined: it can never arrive, so the new one goes on;
//! - anything else sends nothing. It is read again on the next attempt.
//!
//! An arrival also shows without its row, which another part of Orbit may have settled meanwhile:
//! before anything else the protection wallet's balance is read again ([`Held`]), at a block that
//! has every number below the new one. Money that came since the plan was reviewed is in it, and
//! whatever comes later needs the number the new one uses.
use std::path::Path;
use std::sync::{Arc, Mutex};

use alloy::primitives::{Address, B256, U256};
use alloy::providers::Provider;

use super::{protection_budget, same_number};
use crate::error::{Error, Result};
use crate::indexer::store::{IndexerStore, OperationRow};
use crate::onboard::reference_rpc;
use crate::reliability::{
    first_send::{self, FirstSend},
    late_sends,
};

/// Why nothing was sent, for the person; `protection_tools::refusal` gives each its code.
pub(crate) const TOP_UP_WAITS: &str = "An earlier top-up of your protection wallet isn't settled yet, so nothing was sent. Try again in a few minutes.";
pub(crate) const TOP_UP_ARRIVED: &str = "Your protection wallet received money in the meantime, so nothing was sent. Try again if protection isn't on yet.";
pub(crate) const TOP_UP_UNREAD: &str = "Orbit couldn't check your protection wallet's balance yet, so nothing was sent. Try again in a moment.";

/// Whose top-ups are meant.
pub(crate) struct Payer<'a> {
    pub state: &'a Path,
    /// The Safe by its name in Orbit, and by its address.
    pub machine: &'a str,
    pub safe: Address,
    pub chain: &'a str,
    pub operator: Address,
}

/// The protection wallet, and what it held when the plan was last reviewed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Held {
    pub guardian: Address,
    pub balance: U256,
}

/// Where the balance of a plan that pays out of the Safe is kept: in a file of its own, because an
/// earlier Orbit refuses a plan or budget file with a field it doesn't know, and makes no new plan
/// either while such a plan is the newest.
fn held_path(state: &Path, plan: B256) -> std::path::PathBuf {
    state.join("protection-held").join(format!("{plan:x}.json"))
}
/// Kept with `plan` when it is made; without it nothing of that plan is sent.
pub(crate) fn save_held(state: &Path, plan: B256, held: Held) -> std::result::Result<(), String> {
    let bytes = serde_json::to_vec(&held).map_err(|_| "Protection plan is invalid")?;
    crate::watchdog_config::save(&held_path(state, plan), &bytes)
}
pub(crate) fn forget_held(state: &Path, plan: B256) {
    let _ = std::fs::remove_file(held_path(state, plan));
}
/// What the wallet held at the review of the plan whose step `key` is. `None`: it isn't known, as
/// for a plan from an Orbit that didn't keep it.
pub(crate) fn held_of(state: &Path, key: &str) -> Option<Held> {
    let (plan, _) = key
        .strip_prefix(protection_budget::PREFIX)?
        .split_once(':')?;
    let bytes = crate::watchdog_config::read(&held_path(state, plan.parse().ok()?)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// How often the balance is asked for, a second apart: a connection can be a block behind.
const BALANCE_TRIES: u32 = 4;

/// What `guardian` holds at a block in which all of `operator`'s transactions below `nonce` are
/// mined. `Ok(None)`: the connection shows no such block yet. `Err`: it can't be read.
///
/// Some connections ignore the block and answer for their newest one (HyperEVM's public one). So the
/// count is read first: the balance is then from the same block or a later one, as long as one
/// server answers. Behind several servers without block reads, one that lags can't be told apart.
async fn held_now(
    provider: &impl Provider,
    guardian: Address,
    operator: Address,
    nonce: u64,
) -> std::result::Result<Option<U256>, ()> {
    let once = async || {
        let block = provider.get_block_number().await.map_err(drop)?;
        let count = provider.get_transaction_count(operator).number(block).await;
        if count.map_err(drop)? < nonce {
            return Ok(None);
        }
        let balance = provider.get_balance(guardian).number(block).await;
        balance.map(Some).map_err(drop)
    };
    let mut last = once().await;
    for _ in 1..BALANCE_TRIES {
        if matches!(last, Ok(Some(_))) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        last = once().await;
    }
    last
}

/// The earlier top-ups of `payer` that may still arrive, without the one under `key`.
pub(crate) fn open(
    store: &Mutex<IndexerStore>,
    payer: &Payer<'_>,
    key: &str,
) -> Result<Vec<(OperationRow, FirstSend)>> {
    let rows = store.lock().unwrap().probe_operations()?;
    Ok(rows
        .into_iter()
        .filter(|row| protection_budget::restricted(&row.id) && row.id != key)
        .filter(|row| {
            // Its saved review names the Safe itself, whatever that is called now.
            protection_budget::safe_of(payer.state, &row.id)
                .map_or(row.machine == payer.machine, |safe| safe == payer.safe)
        })
        .filter_map(|row| first_send::of(&row).map(|first| (row, first)))
        .filter(|(_, first)| first.from == payer.operator && first.chain == payer.chain)
        .collect())
}

/// Whether the top-up under `key` may be signed at `nonce`: the transactions it then competes with
/// for that number. `held`: the plan's last review; `None` when it doesn't say. An error means that
/// nothing may be sent. Called under the send locks, once `nonce` is known.
pub(crate) async fn competes_with(
    store: &Arc<Mutex<IndexerStore>>,
    provider: &impl Provider,
    payer: &Payer<'_>,
    held: Option<Held>,
    key: &str,
    nonce: u64,
) -> Result<Vec<B256>> {
    let refuse = |words: &str| Error::Config(words.into());
    let held = held.ok_or_else(|| refuse(TOP_UP_UNREAD))?;
    let now_held = held_now(provider, held.guardian, payer.operator, nonce)
        .await
        .map_err(|()| refuse(TOP_UP_UNREAD))?;
    if now_held.is_some_and(|now| now > held.balance) {
        // Settled here too, so the next plan doesn't take it for one that may still arrive.
        for (row, first) in open(store, payer, key)? {
            if let Ok(Some(landed)) = first_send::mined_among(provider, &first.hashes).await {
                let now = chrono::Utc::now().timestamp();
                late_sends::record_mined(store, &row, &first, landed, now);
            }
        }
        return Err(refuse(TOP_UP_ARRIVED));
    }
    let mut rivals = vec![];
    let mut passed = vec![];
    for (row, first) in open(store, payer, key)? {
        if nonce < first.nonce {
            // Below its number both could go through.
            return Err(refuse(TOP_UP_WAITS));
        }
        if nonce == first.nonce {
            rivals.extend(first.hashes);
        } else {
            passed.push((row, first));
        }
    }
    let mut arrived = false;
    let mut unsettled = vec![];
    for (row, first) in passed {
        match first_send::mined_among(provider, &first.hashes).await {
            Err(()) => return Err(refuse(TOP_UP_UNREAD)),
            Ok(Some(landed)) => {
                let now = chrono::Utc::now().timestamp();
                late_sends::record_mined(store, &row, &first, landed, now);
                arrived |= landed.success;
            }
            Ok(None) => unsettled.push((row, first)),
        }
    }
    if arrived {
        return Err(refuse(TOP_UP_ARRIVED));
    }
    for (row, first) in unsettled {
        let by_orbit = same_number::used_by_another(store, provider, &row, &first)
            .await
            .map_err(|_| refuse(TOP_UP_UNREAD))?;
        if !by_orbit && !used_for_good(provider, &first).await {
            return Err(refuse(TOP_UP_WAITS));
        }
    }
    if now_held.is_none() {
        // Something below this number isn't mined yet, so it isn't in any balance.
        return Err(refuse(TOP_UP_UNREAD));
    }
    Ok(rivals)
}

/// Whether the number is used in a final block and nothing signed for `first` is mined, on the
/// sending connection and on one of Orbit's reference connections. A send from before its hash was
/// saved could be what used it: its money is then in the balance the new plan was made with, which
/// is read at a newer block.
async fn used_for_good(provider: &impl Provider, first: &FirstSend) -> bool {
    if !passed_by(provider, first).await {
        return false;
    }
    let limit = std::time::Duration::from_secs(reference_rpc::REFERENCE_READ_TIMEOUT_S);
    for url in reference_rpc::endpoints(&first.chain) {
        let Ok(node) = crate::chain::provider_from_endpoints(&[url], "reference") else {
            continue;
        };
        if let Ok(true) = tokio::time::timeout(limit, passed_by(&node, first)).await {
            return true;
        }
    }
    false
}

/// [`used_for_good`] on one connection. The count is read before the receipts: a send mined in
/// between then still shows.
async fn passed_by(provider: &impl Provider, first: &FirstSend) -> bool {
    let count = match provider.get_transaction_count(first.from).finalized().await {
        // A network without final blocks has only its newest one to go by.
        Err(e)
            if e.as_error_resp()
                .is_some_and(|r| crate::bridges::absence::BRIDGE_NO_FINALITY.contains(&r.code)) =>
        {
            provider.get_transaction_count(first.from).await
        }
        read => read,
    };
    count.is_ok_and(|count| count > first.nonce)
        && first_send::mined_among(provider, &first.hashes).await == Ok(None)
}
