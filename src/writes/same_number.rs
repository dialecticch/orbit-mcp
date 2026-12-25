//! The number (nonce) a send goes out at when an earlier send of the same key may still arrive
//! ([`first_send`]). Called under the send locks, right after the wallet's count was read.
//!
//! - the first send's number is unused: the same number, so only one of the two can go through;
//! - another transaction of Orbit's used it, on the configured and on the reference connection:
//!   the first can never arrive, the next number is safe;
//! - it is used and Orbit can't tell by what: nothing is sent, the operation is open again.
//!
//! The same holds after a person recorded the first send as not sent, for as long as its number is
//! watched. Their record then stays as it is: the watch decides, not the retry.
use std::sync::{Arc, Mutex};

use alloy::primitives::{Address, B256};
use alloy::providers::Provider;

use crate::error::{Error, Result};
use crate::indexer::store::{IndexerStore, OperationQuery, OperationRow};
use crate::reliability::{
    first_send::{self, FirstSend},
    instead_of::{self, Earlier},
    status as st,
};

const EARLIER_MISSING: &str = "An earlier transaction from this wallet hasn't reached the network yet, so this action can't be sent again at its own place. Nothing was sent. Try again with the SAME idempotency_key in a few minutes.";
const UNREADABLE: &str = "Orbit couldn't check what became of the first send of this action, so nothing was sent. Try again with the SAME idempotency_key in a moment.";
const MAY_HAVE_LANDED: &str = "The first send of this action may have gone through after all: a transaction went out in its place. Nothing was sent again. Check whether the action happened (positions, balances, the wallet's transaction at that nonce), then record it with resolve_operation. Don't repeat it under a new idempotency_key before that.";
const NOT_RESENT: &str = "The first send of this transfer may still arrive, and Orbit doesn't send a transfer between networks a second time. Nothing was sent. If it doesn't arrive, cancel it with cancel_unresolved_send or record what happened with resolve_operation. Don't repeat it under a new idempotency_key before that.";

const STILL_WATCHED: &str = "This action was recorded as not sent, and Orbit is still making sure that its first send can't go through any more. Nothing was sent. Try again with the SAME idempotency_key in a few minutes.";

/// How many of Orbit's own later sends are looked at for the number.
const LOOKED_AT: usize = 12;

/// The action a number is asked for.
#[derive(Clone, Copy)]
pub(crate) struct Asked<'a> {
    pub key: &'a str,
    /// It closes, withdraws or cancels an order (`take_number::is_way_out`).
    pub way_out: bool,
    /// The sending connection, by name.
    pub sending: &'a str,
}

/// The number to sign with, and whether an earlier send may still arrive at that same number.
/// `count` is the wallet's pending count. An error means that nothing may be sent.
pub(crate) async fn for_send(
    store: &Arc<Mutex<IndexerStore>>,
    provider: &impl Provider,
    operator: Address,
    chain: &str,
    asked: Asked<'_>,
    count: u64,
) -> Result<(u64, bool)> {
    let key = asked.key;
    let row = store.lock().unwrap().get_operation(key)?;
    // The caller checked this before it read the wallet's count. The watch can have written since
    // then that the first send arrived, and then nothing goes out again.
    if let Some(row) = row
        .as_ref()
        .filter(|row| crate::reliability::may_have_been_sent(row))
    {
        return Err(crate::writes::execute::in_flight_refusal(
            key,
            row.tx_hash.as_deref(),
            &row.status,
        ));
    }
    let Some((row, first)) = row.and_then(|row| first_send::of(&row).map(|f| (row, f))) else {
        return Ok((count, false));
    };
    let not_sent = first_send::recorded_not_sent(&row);
    let refuse = |why: &str| {
        if not_sent {
            Error::Config(STILL_WATCHED.into())
        } else {
            open_again(store, &row, &first, why)
        }
    };
    if row.kind == "bridge" {
        // At the first one's own number only one of the two can go through.
        if first.from == operator && first.chain == chain && count == first.nonce {
            if not_sent {
                return Ok((count, false));
            }
            // The network refused it for want of gas, so it goes out again as soon as the wallet
            // can pay. That can't move the money twice: both have this number, and once it's used
            // this isn't reached and nothing goes out at a higher one.
            if first.gas_refused {
                return Ok((count, true));
            }
        }
        return Err(refuse(NOT_RESENT));
    }
    if first.from != operator || first.chain != chain {
        return Err(refuse(MAY_HAVE_LANDED));
    }
    if count == first.nonce {
        return Ok((count, true));
    }
    if count < first.nonce {
        return Err(Error::Config(EARLIER_MISSING.into()));
    }
    // The first send's own hash says that it went through.
    match first_send::mined_among(provider, &first.hashes).await {
        Err(()) => return Err(Error::Rpc(UNREADABLE.into())),
        Ok(Some(landed)) => {
            let now = chrono::Utc::now().timestamp();
            crate::reliability::late_sends::record_mined(store, &row, &first, landed, now);
            return Err(Error::Config(format!(
                "{} (tx {:?}). Nothing was sent again.",
                if landed.success {
                    "The first send of this action arrived after all and went through"
                } else {
                    "The first send of this action arrived after all and failed, so nothing moved"
                },
                landed.hash,
            )));
        }
        Ok(None) => {}
    }
    // An earlier transfer it was sent in place of took the number: this action can't arrive.
    match instead_of::look(
        provider,
        chain,
        operator,
        first.nonce,
        &first.instead_of,
        asked.sending,
    )
    .await
    {
        Earlier::Final(_) => return Ok((count, false)),
        // A way out goes on at the next number. Its first versions get a row of their own first,
        // or nothing is sent.
        Earlier::Mined(won) if won.safe && asked.way_out && first.way_out => {
            let now = chrono::Utc::now().timestamp();
            let kept = instead_of::kept_apart(&row, now)
                .ok_or_else(|| Error::Config(UNREADABLE.into()))?;
            store.lock().unwrap().record_operation(&kept)?;
            return Ok((count, false));
        }
        Earlier::Mined(won) => {
            let until = instead_of::Until::of(&won, chain, asked.way_out && first.way_out);
            return Err(Error::Config(instead_of::not_final(&won, until)));
        }
        Earlier::Unread => return Err(Error::Rpc(UNREADABLE.into())),
        Earlier::NotMined => {}
    }
    // Another send of Orbit's is still open at that number: which of the two wins isn't known yet.
    let holder = crate::writes::nonce_slot::held_at(
        &store.lock().unwrap(),
        operator,
        chain,
        first.nonce,
        &[key],
    )
    .map_err(Error::Config)?;
    if let Some(holder) = holder {
        return Err(Error::Config(holder.refusal()));
    }
    if used_by_another(store, provider, &row, &first).await? {
        return Ok((count, false));
    }
    Err(refuse(MAY_HAVE_LANDED))
}

/// Whether a mined transaction Orbit recorded under another operation has the first send's
/// number. Only sends Orbit made itself count: a found bridge transfer (`bridge`) could be the
/// first send under another name.
pub(crate) async fn used_by_another(
    store: &Arc<Mutex<IndexerStore>>,
    provider: &impl Provider,
    row: &OperationRow,
    first: &FirstSend,
) -> Result<bool> {
    let other = other_at_number(store, provider, row, first).await?;
    Ok(other.is_some())
}

/// Which transaction that is.
pub(crate) async fn other_at_number(
    store: &Arc<Mutex<IndexerStore>>,
    provider: &impl Provider,
    row: &OperationRow,
    first: &FirstSend,
) -> Result<Option<B256>> {
    use alloy::consensus::Transaction as _;
    let mut later: Vec<(i64, B256)> = store
        .lock()
        .unwrap()
        .operations_page(OperationQuery {
            since: row.created_unix,
            limit: 500,
            ..Default::default()
        })?
        .iter()
        .filter(|o| {
            o.id != row.id
                && o.created_unix >= row.created_unix
                && matches!(
                    o.kind.as_str(),
                    "execute" | "swap" | "guardian_funding" | "operator_native"
                )
        })
        .filter_map(|o| Some((o.created_unix, o.tx_hash.as_deref()?.parse().ok()?)))
        .collect();
    later.sort_unstable_by_key(|(created, _)| *created);
    for (_, hash) in later.into_iter().take(LOOKED_AT) {
        match provider.get_transaction_by_hash(hash).await {
            Ok(Some(tx))
                if tx.block_hash.is_some()
                    && tx.inner.signer() == first.from
                    && tx.nonce() == first.nonce =>
            {
                return Ok(confirmed(first, hash).await?.then_some(hash));
            }
            Ok(_) => {}
            Err(_) => return Err(Error::Rpc(UNREADABLE.into())),
        }
    }
    Ok(None)
}

/// Orbit's reference connection must show the same mined transaction: a wrong answer here would
/// let a second order out. Anything else sends nothing and leaves the row for a later try.
async fn confirmed(first: &FirstSend, hash: B256) -> Result<bool> {
    use crate::onboard::reference_rpc;
    let unconfirmed = || Error::Rpc(UNREADABLE.into());
    let reference = reference_rpc::reference_provider(&first.chain)
        .await
        .ok_or_else(unconfirmed)?;
    match reference_rpc::mined_slot(&reference, hash).await {
        Some(Some((from, nonce))) if from == first.from && nonce == first.nonce => Ok(true),
        _ => Err(unconfirmed()),
    }
}

/// The operation is unresolved again, so every later try is refused and its amount stays
/// counted until somebody establishes what happened. Returns the refusal.
fn open_again(
    store: &Arc<Mutex<IndexerStore>>,
    row: &OperationRow,
    first: &FirstSend,
    why: &str,
) -> Error {
    let now = chrono::Utc::now().timestamp();
    let open = OperationRow {
        status: st::MANUAL_CHECK_REQUIRED.into(),
        reason_code: Some("first_send_may_have_landed".into()),
        reason: Some(format!("{why} (nonce {})", first.nonce)),
        remediation: Some(
            "check the wallet's transaction at that nonce before retrying: a retry may double-execute"
                .into(),
        ),
        tx_hash: None,
        detail_json: first_send::reopened(&row.detail_json, first, None),
        updated_unix: now,
        ..row.clone()
    };
    let g = store.lock().unwrap();
    // Not written, the row still keeps the number, so the next try is refused the same way.
    if let Err(e) = g.record_operation(&open).and_then(|()| {
        g.record_attempt(
            &open.id,
            now,
            &open.status,
            open.reason_code.as_deref(),
            open.reason.as_deref(),
        )
    }) {
        tracing::warn!(op = %row.id, error = %e, "could not reopen an operation whose first send may have landed");
    }
    Error::BroadcastUnknown(why.into())
}
