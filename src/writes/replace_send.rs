//! A gas transfer the network dropped keeps its number (nonce), and nothing else of that wallet
//! may use a later one ([`super::nonce_slot`]). Its saved bytes aren't sent again once its review
//! window is over, so without a way on it would hold the wallet for good.
//!
//! The way on is a new reviewed plan at the same number: only one of the two can ever go through.
//! It is offered only once every connection shows that the earlier transfer isn't there
//! ([`replaceable`]), asked again right before the new one is signed ([`number_for`]). Both rows
//! stay open until the number is used; each is then settled by its own receipt or closed as never
//! on the network ([`never_on_chain`]).
use std::path::Path;

use alloy::primitives::{Address, B256};
use alloy::providers::Provider;
use serde::{Deserialize, Serialize};

use super::nonce_slot;
use crate::indexer::store::{IndexerStore, OperationRow};
use crate::onboard::reference_rpc;
use crate::pipeline::PipelineCtx;
use crate::reliability::{NONCE_UNCONSUMED_CONFIRM_S, status as st};
use crate::settings::Settings;

type Result<T> = std::result::Result<T, String>;

/// A gas plan's review window; its saved bytes may be sent again until it is over.
const WINDOW_S: i64 = 300;

/// Added to the sentence the person approves.
pub(crate) const SENTENCE: &str = " It replaces your earlier gas transfer from this wallet, which hasn't gone through: only one of the two can.";
/// The status of a transfer that a new plan can replace.
pub(crate) const CAN_BE_REPLACED: &str = "This transfer hasn't gone through, and the network doesn't show it any more. If it is still needed, prepare a new plan: it replaces this one, so only one of them can go through.";
/// The status of a transfer whose number the earlier one used after all.
pub(crate) const EARLIER_WENT_THROUGH: &str = "Your earlier transfer went through after all, so this one can't any more. Nothing was sent twice.";
/// Added to "can't confirm yet" while the transfer is open.
pub(crate) const HOLDS_BACK: &str =
    " Until that is clear, Orbit can hold back other sends from this wallet on this network.";
const HOLDS_BACK_NEXT: &str = "Tell the user the status_line. Call get_gas_send_status again in a few minutes: once the network doesn't show this transfer any more, it says that a new plan can replace it. If it stays like this and another send from this wallet is held back, list_incomplete_operations shows it, and once the user has checked that it didn't go out, resolve_operation can record that. Orbit checks it too before it records anything.";
/// Its number was used, and Orbit can't tell by what: looking again changes nothing.
const CHECK_BY_HAND_NEXT: &str = "Tell the user the status_line. Orbit can't settle this by itself: list_incomplete_operations shows the transfer with its number. Have the user check which transaction the wallet sent at that number, then record what they found with resolve_operation.";
/// The status of a transfer a person recorded as not sent.
pub(crate) const RECORDED_NOT_SENT: &str = "This transfer was recorded as not sent, and Orbit hasn't seen it go through. If it still does, this status will say so.";
const TOO_SOON: &str = "The earlier gas transfer from this wallet was sent only a few minutes ago and can still go through; nothing was sent. Check it with get_gas_send_status.";
const NOT_SHOWN: &str = "Orbit couldn't confirm on every network connection that the earlier gas transfer from this wallet is gone, so nothing was sent. Try again in a few minutes.";
const CHANGED: &str = "The earlier gas transfer from this wallet isn't as it was at the review any more; nothing was sent. Check it with get_gas_send_status, then prepare the plan again if it is still needed.";
/// A replacement below this is refused by a node that still has the earlier transfer.
pub(crate) const FEE_TOO_LOW: &str = "Replacing the earlier gas transfer needs a higher network fee than Orbit allows at today's prices, so nothing was sent. Try again when network fees are higher.";

/// The unresolved gas transfers a plan replaces, as the person reviewed them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replaces {
    pub nonce: u64,
    pub hashes: Vec<B256>,
    /// The highest price signed at this number so far.
    pub gas_price: u128,
}

impl Replaces {
    /// At least an eighth above every earlier one: nodes take a replacement from 10% up.
    pub fn least_price(&self) -> u128 {
        self.gas_price.saturating_mul(9).div_ceil(8)
    }
}

/// One gas transfer that may still go through.
pub(crate) struct Open {
    nonce: u64,
    pub hash: B256,
    pub gas_price: u128,
    first_sent: i64,
    pub last_sent: i64,
}

fn unreadable<E>(_: E) -> String {
    "Orbit could not check its other sends from this wallet; nothing was sent.".into()
}

/// Whether a ledger row is a gas transfer's.
pub(crate) fn is_gas(id: &str) -> bool {
    id.starts_with("gas_route:") || id.starts_with("gas_return:")
}

/// The saved transaction of a gas transfer's ledger row.
fn open(state: &Path, row: &OperationRow, nonce: u64) -> Option<Open> {
    let (tx, attempt) = if let Some(id) = row.id.strip_prefix("gas_route:") {
        crate::gas_route::saved_send(state, id.parse().ok()?)?
    } else {
        super::gas_return::saved_send(state, row.id.strip_prefix("gas_return:")?.parse().ok()?)?
    };
    (attempt.nonce == nonce).then_some(Open {
        nonce,
        hash: attempt.tx_hash,
        gas_price: tx.gas_price,
        first_sent: row.created_unix,
        // Written right before every broadcast, repeats included.
        last_sent: row.updated_unix,
    })
}

/// The gas transfers of `from` that can still take `count`, the wallet's next number. `None` when
/// there is none, or when any other send holds a number: that one isn't replaced here.
///
/// One a person recorded as not sent counts too: its bytes may still be with a node.
pub(crate) fn open_transfers(
    store: &IndexerStore,
    state: &Path,
    from: Address,
    chain: &str,
    count: u64,
    // Rows the caller has its own rule for.
    aside: impl Fn(&OperationRow) -> bool,
) -> Result<Option<Vec<Open>>> {
    let held = store.pending_operations().map_err(unreadable)?;
    let attested = store
        .operations_of_kind(super::operator_native::KIND)
        .map_err(unreadable)?
        .into_iter()
        .filter(|row| row.status == st::NOT_EXECUTED_ATTESTED);
    let mut all = Vec::new();
    for row in held.into_iter().chain(attested) {
        let Some((_, _, nonce)) = nonce_slot::slot(&row)
            .filter(|(f, c, nonce)| *f == from && c == chain && *nonce >= count)
        else {
            continue;
        };
        if aside(&row) {
            continue;
        }
        match open(state, &row, nonce) {
            Some(found) if nonce == count => all.push(found),
            _ => return Ok(None),
        }
    }
    Ok((!all.is_empty()).then_some(all))
}

/// What the status says, and what comes next, for a gas transfer nothing is seen of: `unconfirmed`
/// and what that means, by what the ledger holds under `row`.
pub(crate) fn unseen_words(
    ctx: &PipelineCtx,
    row: &str,
    unconfirmed: &str,
) -> (String, &'static str) {
    let status = ctx
        .indexer
        .lock()
        .ok()
        .and_then(|store| store.get_operation(row).ok().flatten())
        .map(|row| row.status);
    match status.as_deref() {
        Some(st::NOT_EXECUTED_ATTESTED) => (
            RECORDED_NOT_SENT.to_owned(),
            "Tell the user the status_line. Nothing needs to be done for this transfer.",
        ),
        // The ones that hold their number (`IndexerStore::pending_operations`).
        Some(st::PENDING | st::SEND_UNCONFIRMED) => {
            (format!("{unconfirmed}{HOLDS_BACK}"), HOLDS_BACK_NEXT)
        }
        Some(st::MANUAL_CHECK_REQUIRED) => (unconfirmed.to_owned(), CHECK_BY_HAND_NEXT),
        _ => (
            unconfirmed.to_owned(),
            "Tell the user the status_line. Call get_gas_send_status again later.",
        ),
    }
}

/// Whether one connection shows none of `hashes`, and the wallet's number still unused. The number
/// is read last: a transfer mined between the reads shows there. Unanswered is never "gone".
async fn gone_on(
    provider: &crate::chain::RootProvider,
    chain_id: u64,
    from: Address,
    nonce: u64,
    hashes: &[B256],
) -> bool {
    if provider.get_chain_id().await.ok() != Some(chain_id) {
        return false;
    }
    for hash in hashes {
        if reference_rpc::has_receipt(provider, *hash).await != Some(false)
            || reference_rpc::knows_transaction(provider, *hash).await != Some(false)
        {
            return false;
        }
    }
    reference_rpc::next_nonce(provider, from)
        .await
        .is_some_and(|count| count <= nonce)
}

/// [`gone_on`] every configured connection and one of Orbit's own.
async fn gone_everywhere(
    settings: &Settings,
    chain: &str,
    chain_id: u64,
    from: Address,
    nonce: u64,
    hashes: &[B256],
) -> bool {
    let urls = match settings.rpc_urls.get(chain) {
        Some(endpoints) => endpoints.list(),
        None => return false,
    };
    let Some(reference) = reference_rpc::reference_provider(chain).await else {
        return false;
    };
    if urls.is_empty() || !gone_on(&reference, chain_id, from, nonce, hashes).await {
        return false;
    }
    for url in urls {
        let Ok(provider) = crate::chain::provider_from_endpoints(&[url], "sent transfer") else {
            return false;
        };
        if !gone_on(&provider, chain_id, from, nonce, hashes).await {
            return false;
        }
    }
    true
}

/// Whether another transaction may be signed at the number of the transfers in `open`: their window
/// is over, and no connection shows them any more. `Err` says why not.
pub(crate) async fn may_be_replaced(
    settings: &Settings,
    chain: &str,
    chain_id: u64,
    from: Address,
    count: u64,
    open: &[Open],
) -> Result<()> {
    let at = chrono::Utc::now().timestamp();
    if open.iter().any(|o| {
        at.saturating_sub(o.first_sent) <= WINDOW_S
            || at.saturating_sub(o.last_sent) < NONCE_UNCONSUMED_CONFIRM_S
    }) {
        return Err(TOO_SOON.into());
    }
    let hashes: Vec<B256> = open.iter().map(|o| o.hash).collect();
    if !gone_everywhere(settings, chain, chain_id, from, count, &hashes).await {
        return Err(NOT_SHOWN.into());
    }
    Ok(())
}

/// The unresolved gas transfers from this wallet that a new plan may replace now. `Ok(None)`: none
/// stands in the way. `Err`: one does and may still go through, or that couldn't be ruled out.
pub(crate) async fn replaceable(
    ctx: &PipelineCtx,
    chain: &str,
    chain_id: u64,
    from: Address,
) -> Result<Option<Replaces>> {
    let provider = ctx.providers.get(chain).map_err(|_| NOT_SHOWN)?.clone();
    let count = provider
        .get_transaction_count(from)
        .await
        .map_err(|_| NOT_SHOWN)?;
    let open = {
        let store = ctx.indexer.lock().map_err(unreadable)?;
        open_transfers(
            &store,
            &ctx.settings.state_dir(),
            from,
            chain,
            count,
            |_| false,
        )?
    };
    let Some(open) = open else {
        return Ok(None);
    };
    may_be_replaced(&ctx.settings, chain, chain_id, from, count, &open).await?;
    Ok(Some(Replaces {
        nonce: open[0].nonce,
        hashes: open.iter().map(|o| o.hash).collect(),
        gas_price: open.iter().map(|o| o.gas_price).max().unwrap_or_default(),
    }))
}

/// The number a reviewed gas plan signs at, asked under both send locks right before it signs.
/// Without an earlier transfer to replace that is the wallet's next free one; with one it is
/// exactly the earlier transfer's, or nothing is signed. `row` is the plan's own ledger row.
pub(crate) async fn number_for(
    ctx: &PipelineCtx,
    chain: &str,
    chain_id: u64,
    from: Address,
    reviewed: Option<&Replaces>,
    row: &str,
) -> Result<u64> {
    let provider = ctx
        .providers
        .get(chain)
        .map_err(|_| "Nonce unavailable")?
        .clone();
    let Some(reviewed) = reviewed else {
        let nonce = provider
            .get_transaction_count(from)
            .pending()
            .await
            .map_err(|_| "Nonce unavailable")?;
        let store = ctx.indexer.lock().map_err(unreadable)?;
        // Never at a nonce another unresolved Orbit send still holds.
        return match nonce_slot::held_by_another(&store, from, chain, nonce, row)? {
            Some(holder) => Err(holder.refusal()),
            None => Ok(nonce),
        };
    };
    match replaceable(ctx, chain, chain_id, from).await? {
        // Every transfer still open there is one the person was told about.
        Some(now)
            if now.nonce == reviewed.nonce
                && now.hashes.iter().all(|h| reviewed.hashes.contains(h)) =>
        {
            Ok(now.nonce)
        }
        _ => Err(CHANGED.into()),
    }
}

/// Whether one of the replaced transfers was mined, so the one that replaces them can't be.
pub(crate) async fn earlier_went_through(
    ctx: &PipelineCtx,
    chain: &str,
    replaces: Option<&Replaces>,
) -> bool {
    let (Some(replaces), Ok(provider)) = (replaces, ctx.providers.get(chain)) else {
        return false;
    };
    for hash in &replaces.hashes {
        if matches!(
            super::operator_native::mined(provider, *hash).await,
            Ok(Some(_))
        ) {
            return true;
        }
    }
    false
}

/// Whether a send with no receipt is proven never to have been on its network: its number is used
/// at the finalized head on every endpoint while none has it, in two passes across a finalized
/// advance (`bridges::absence`). A sighting is recorded and ends that for good. The proof is kept
/// under `op`, so an interrupted close is finished on the next look; any failed read or write
/// changes nothing.
pub(crate) async fn never_on_chain(
    ctx: &PipelineCtx,
    op: &str,
    tx: &super::operator_native::NativeTx,
    attempt: &super::operator_native::Attempt,
) -> bool {
    use crate::bridges::absence::{Evidence, SourceTx, Step, decide, observe_detailed};
    let history = {
        let Ok(store) = ctx.indexer.lock() else {
            return false;
        };
        match store.absence(op) {
            Ok(h) => h,
            Err(_) => return false,
        }
    };
    if history.as_ref().is_some_and(|h| h.closed_unix.is_some()) {
        return true;
    }
    let evidence = Evidence::Slot {
        from: tx.from,
        nonce: attempt.nonce,
    };
    let (obs, seen_block) = observe_detailed(
        &ctx.settings,
        &tx.chain,
        &attempt.tx_hash.to_string(),
        &evidence,
    )
    .await;
    let at = chrono::Utc::now().timestamp();
    let Ok(store) = ctx.indexer.lock() else {
        return false;
    };
    if obs == SourceTx::Present {
        // Seen now: from here on it never closes.
        if store.note_seen(op, seen_block, at).is_err() {
            tracing::warn!(op, "could not record that a gas transfer was seen");
        }
        return false;
    }
    let first = history
        .as_ref()
        .map(|h| h.first_finalized)
        .filter(|f| *f > 0);
    match decide(false, first, &obs) {
        // Re-checked in SQL: never seen, a first pass held, not yet closed.
        Step::Close => store.mark_absence_closed(op, at).unwrap_or(false),
        Step::Record { finalized } => {
            // INSERT OR IGNORE: never onto a row a sighting created.
            if store.record_absence(op, finalized, at).is_err() {
                tracing::warn!(op, "could not record a gas transfer's absence pass");
            }
            false
        }
        _ => false,
    }
}

#[cfg(test)]
#[path = "replace_send_tests.rs"]
pub(crate) mod tests;
