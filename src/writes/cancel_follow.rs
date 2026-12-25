//! What becomes of a cancel once it is out, also after a restart and when nobody asks again.
//!
//! The waiting send and its cancels share one number, so only one of them can go through. The row
//! stays open, with its amount counted, until one of the cancels is final on the sending connection
//! and on one of Orbit's reference connections (`instead_of::look`). A cancel in a block that can
//! still be taken back closes nothing.
//!
//! The same pass notes which sends with a known hash are still unmined: only those are offered for
//! a cancel (`cancel::eligible`).
use std::sync::{Arc, Mutex};

use alloy::{primitives::B256, providers::Provider};
use serde_json::{Value, json};

use crate::{
    chain::Providers,
    error::Result,
    indexer::{IndexerStore, store::OperationRow},
    reliability::{
        BroadcastProbe, NONCE_UNCONSUMED_CONFIRM_S,
        first_send::{self, Landed},
        instead_of::{self, Earlier},
        parse_broadcast_probe, settle_reservation_checked, status as st,
    },
};

/// In a `broadcast_probe`: when Orbit last found this send's number unused, at least
/// [`NONCE_UNCONSUMED_CONFIRM_S`] after the send. Taken off once the number is used.
const UNMINED: &str = "unmined_since";
/// In a `broadcast_probe`: the hash a pass first saw, and when ([`waits_since`]).
const FIRST_SEEN: &str = "first_seen";
/// In a `broadcast_probe`: its transaction is mined, so there is nothing left to cancel or to ask.
const MINED_NOTED: &str = "source_mined";

pub(super) const CANCELLED: &str = "Cancelled with your approval: Orbit sent an empty transfer to its own wallet in the original's place, so the original can no longer go through.";
const MINED: &str = "The cancel went through, but it isn't confirmed for good yet.";
const NETWORK: &str = "The network hasn't made it final.";
const UNTIL_THEN: &str =
    "Until then the original stays open and its amount stays counted. Orbit keeps checking.";

/// `held_up`: what Orbit waits for when it isn't the network (`instead_of::Won`).
fn not_final(held_up: Option<&str>) -> String {
    format!("{MINED} {} {UNTIL_THEN}", held_up.unwrap_or(NETWORK))
}

pub(super) fn is_not_final(reason: &str) -> bool {
    reason.starts_with(MINED)
}
const WAITING: &str = "The cancel was sent and is waiting to be included. Until it is, the original can still go through. Orbit keeps checking.";
const ORIGINAL_WON: &str =
    "The network took the original before the cancel. Orbit is recording its result.";

/// The statuses a send can be cancelled from.
pub(super) fn is_open(status: &str) -> bool {
    matches!(
        status,
        st::MANUAL_CHECK_REQUIRED | st::PENDING | st::SEND_UNCONFIRMED
    )
}

pub(super) fn is_unmined(detail_json: &str) -> bool {
    serde_json::from_str::<Value>(detail_json).is_ok_and(|d| d["broadcast_probe"][UNMINED].is_i64())
}

fn is_noted(op: &OperationRow, name: &str) -> bool {
    serde_json::from_str::<Value>(&op.detail_json).is_ok_and(|d| d["broadcast_probe"][name] == true)
}

pub(super) enum Seen {
    /// The send itself is mined.
    Original(Landed),
    /// A cancel is mined, for good.
    Final,
    /// A cancel is mined, and that can still change. With why, when Orbit waits for a connection
    /// and not for the network.
    Mined(Option<String>),
    /// Neither is mined.
    Open,
    Unread,
}

pub(super) async fn look(
    provider: &impl Provider,
    op: &OperationRow,
    probe: &BroadcastProbe,
    cancels: &[B256],
    sending: &str,
) -> Seen {
    match first_send::mined_among(provider, &first_send::all_hashes(op)).await {
        Err(()) => return Seen::Unread,
        Ok(Some(landed)) => return Seen::Original(landed),
        Ok(None) => {}
    }
    match instead_of::look(
        provider,
        &probe.chain,
        probe.from,
        probe.nonce,
        cancels,
        sending,
    )
    .await
    {
        Earlier::Final(_) => Seen::Final,
        Earlier::Mined(won) => Seen::Mined(won.held_up),
        Earlier::NotMined => Seen::Open,
        Earlier::Unread => Seen::Unread,
    }
}

/// Writes what was seen, only over the row it was seen for. False: nothing changed, or the row did
/// meanwhile, and the next pass looks again.
pub(super) fn note(
    store: &Mutex<IndexerStore>,
    op: &OperationRow,
    seen: &Seen,
    now: i64,
) -> Result<bool> {
    let mut new = op.clone();
    match seen {
        // Recorded already: its own resolver has the word, also while a transfer is on its way.
        Seen::Original(landed)
            if op.status != st::MANUAL_CHECK_REQUIRED
                && op.tx_hash.as_deref().and_then(|h| h.parse().ok()) == Some(landed.hash) =>
        {
            return Ok(false);
        }
        Seen::Final => {
            new.status = st::CANCELLED.into();
            new.reason_code = None;
            new.reason = Some(CANCELLED.into());
            new.remediation = None;
        }
        // The ordinary pass records the result from its receipt.
        Seen::Original(landed) => {
            new.status = st::PENDING.into();
            new.tx_hash = Some(format!("{:?}", landed.hash));
            new.reason = Some(ORIGINAL_WON.into());
        }
        Seen::Mined(held_up) => new.reason = Some(not_final(held_up.as_deref())),
        // Taken back by the network: both are open again.
        Seen::Open if op.reason.as_deref().is_some_and(is_not_final) => {
            new.reason = Some(WAITING.into())
        }
        Seen::Open | Seen::Unread => return Ok(false),
    }
    if new.status == op.status && new.reason == op.reason {
        return Ok(false);
    }
    new.updated_unix = now;
    let store = store.lock().unwrap();
    store.atomically(|s| {
        if !s.replace_operation_if_unchanged(op, &new)? {
            return Ok(false);
        }
        if new.status == st::CANCELLED {
            settle_reservation_checked(s, &new.machine, &new.id, st::CANCELLED)?;
            // Else asking again under its key would be answered "pending" for good.
            s.drop_unsettled_execution(&new.id)?;
        }
        if new.status != op.status {
            s.record_attempt(
                &new.id,
                now,
                &new.status,
                Some("cancel_unresolved_send"),
                new.reason.as_deref(),
            )?;
        }
        Ok(true)
    })
}

/// When this very send was signed. A row from an earlier version doesn't say: it counts from the
/// first pass that saw its hash, which is noted here.
fn waits_since(op: &OperationRow, now: i64) -> (i64, Option<OperationRow>) {
    let Ok(mut detail) = serde_json::from_str::<Value>(&op.detail_json) else {
        return (now, None);
    };
    let probe = &mut detail["broadcast_probe"];
    if let Some(sent) = probe["sent_unix"].as_i64() {
        return (sent, None);
    }
    let hash = json!(op.tx_hash);
    if probe[FIRST_SEEN]["hash"] == hash
        && let Some(at) = probe[FIRST_SEEN]["at"].as_i64()
    {
        return (at, None);
    }
    probe[FIRST_SEEN] = json!({"hash": hash, "at": now});
    let noted = OperationRow {
        detail_json: detail.to_string(),
        ..op.clone()
    };
    (now, Some(noted))
}

/// `op` with the note whether its send is still unmined. `None`: it says so already.
fn with_unmined(op: &OperationRow, unmined: bool, left: bool, now: i64) -> Option<OperationRow> {
    if is_unmined(&op.detail_json) == unmined && !left {
        return None;
    }
    let mut detail: Value = serde_json::from_str(&op.detail_json).ok()?;
    let probe = detail.get_mut("broadcast_probe")?.as_object_mut()?;
    if unmined {
        probe.insert(UNMINED.into(), json!(now));
    } else {
        probe.remove(UNMINED);
    }
    if left {
        probe.insert(MINED_NOTED.into(), json!(true));
    }
    Some(OperationRow {
        detail_json: detail.to_string(),
        ..op.clone()
    })
}

/// One look at every open send that has a cancel out, or a known hash and no result.
pub(crate) async fn follow(store: &Arc<Mutex<IndexerStore>>, providers: &Providers, now: i64) {
    let rows = match store.lock().unwrap().probe_operations() {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, "cancels could not be followed on this pass");
            return;
        }
    };
    for op in rows.into_iter().filter(|op| is_open(&op.status)) {
        let Some(probe) = parse_broadcast_probe(&op.detail_json).filter(|p| p.target != "dev")
        else {
            continue;
        };
        let Ok(provider) = providers.get(&probe.chain) else {
            continue;
        };
        let cancels = super::cancel::saved_cancels(&op.detail_json);
        let written = if cancels.is_empty() {
            if op.tx_hash.is_none() || is_noted(&op, MINED_NOTED) {
                continue;
            }
            let (since, noted) = waits_since(&op, now);
            if now - since < NONCE_UNCONSUMED_CONFIRM_S {
                match noted {
                    Some(new) => store
                        .lock()
                        .unwrap()
                        .replace_operation_if_unchanged(&op, &new),
                    None => continue,
                }
            } else {
                // Mined transactions only: one waiting in the mempool is what this is about.
                let Ok(count) = provider.get_transaction_count(probe.from).await else {
                    continue;
                };
                // A transfer between networks stays open long after it left: asked once more only.
                let left = op.kind == "bridge"
                    && count > probe.nonce
                    && matches!(
                        first_send::mined_among(provider, &first_send::all_hashes(&op)).await,
                        Ok(Some(_))
                    );
                match with_unmined(&op, count <= probe.nonce, left, now) {
                    Some(new) => store
                        .lock()
                        .unwrap()
                        .replace_operation_if_unchanged(&op, &new),
                    None => continue,
                }
            }
        } else {
            let sending = instead_of::names(providers.endpoints(&probe.chain).unwrap_or_default());
            let seen = look(provider, &op, &probe, &cancels, &sending).await;
            note(store, &op, &seen, now)
        };
        if let Err(error) = written {
            tracing::warn!(op = %op.id, %error, "what became of a cancel could not be saved");
        }
    }
}
