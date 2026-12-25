//! Sends that were given up without an answer and can still arrive ([`first_send`]).
//!
//! Only their nonce says when that is over, so it is watched until it is used, with no time
//! limit. A send that arrives late gets its real result, its operation is listed again and its
//! amount counts again, also when nobody retries it. When the nonce is used and nothing shows by
//! what, the operation needs a check and its amount counts.
//!
//! The reconcile pass watches ([`watch`]); an action that spends also looks right before its
//! limits are decided ([`before_limits`]). Without such a send neither reads anything.
//!
//! The read-only build watches too, but only writes down what the send's own hash or the earlier
//! transfer it competes with shows. What else used the nonce is left to a build that sends.
use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicI64, Ordering},
};

use alloy::primitives::Address;
use alloy::providers::Provider;

use super::instead_of::{self, Earlier, Won};
use super::{NONCE_UNCONSUMED_CONFIRM_S, first_send, settle_reservation_checked, status as st};
use crate::chain::Providers;
use crate::error::Result;
use crate::indexer::IndexerStore;
use crate::indexer::store::{OperationRow, SpendRow};
use first_send::{FirstSend, Landed};

/// How long an action that spends waits for these reads. Unread, the amounts count.
#[cfg(feature = "write")]
const BEFORE_LIMITS: std::time::Duration = std::time::Duration::from_secs(5);
/// Watched on every pass for this long, then ever less often, at most this far apart.
const EVERY_PASS_S: i64 = 3_600;
const LONGEST_WAIT_S: i64 = 900;

const LANDED: &str = "The first send of this action was thought lost and arrived later";
const TAKEN: &str = "A transaction went out at this send's nonce and Orbit can't show that it was another one, so the action may have happened. Its amount counts. Check the wallet's transaction at that nonce, then record it with resolve_operation. Don't repeat the action before that.";

/// What the network shows about one watched send.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Seen {
    /// Its nonce is unused: it can still arrive.
    Waiting,
    /// The same, after an earlier transfer had been seen there.
    TakenBack,
    Mined(Landed),
    /// Another send of Orbit's used the nonce for good, on both connections.
    #[cfg_attr(not(feature = "write"), allow(dead_code))]
    Replaced,
    /// The earlier transfer it was sent in place of used the nonce, for good.
    EarlierWon(Won),
    /// The nonce is used and nothing shows by what.
    #[cfg_attr(not(feature = "write"), allow(dead_code))]
    Unclear,
    Unread,
}

/// The rows to watch, oldest first.
fn watched(store: &Mutex<IndexerStore>) -> Vec<(OperationRow, FirstSend)> {
    let rows = store.lock().unwrap().probe_operations().unwrap_or_default();
    let mut rows: Vec<_> = rows
        .into_iter()
        .filter(|op| op.tx_hash.is_none())
        .filter(|op| {
            super::never_reached_chain(&op.status)
                || matches!(op.status.as_str(), st::SETTLED | st::RPC_UNAVAILABLE)
                // Open for a check already; its own receipt can still settle it.
                || op.status == st::MANUAL_CHECK_REQUIRED
        })
        .filter_map(|op| first_send::of(&op).map(|first| (op, first)))
        .filter(|(op, first)| !still_on_its_action(store, op, first.nonce))
        .filter(|(op, first)| op.status != st::MANUAL_CHECK_REQUIRED || !first.hashes.is_empty())
        .collect();
    rows.sort_by_key(|(op, _)| op.created_unix);
    rows
}

/// First versions kept apart (`instead_of::kept_apart`) while their action's own row still has
/// them: that row is watched, so they don't count twice.
fn still_on_its_action(store: &Mutex<IndexerStore>, op: &OperationRow, nonce: u64) -> bool {
    let Some(key) = instead_of::superseded_key(&op.detail_json) else {
        return false;
    };
    let own = store.lock().unwrap().get_operation(&key);
    match own {
        Ok(own) => own
            .and_then(|own| first_send::recorded(&own.detail_json))
            .is_some_and(|own| own.nonce == nonce),
        // Unread: looked at again on the next pass.
        Err(_) => true,
    }
}

fn due(created: i64, last: i64, now: i64) -> bool {
    let age = now - created;
    let every = (age / 120).clamp(1, LONGEST_WAIT_S);
    age < EVERY_PASS_S || now / every != last / every
}

/// What the network shows about `first`. `used` is the wallet's count of mined transactions.
pub(crate) async fn look(
    store: &Arc<Mutex<IndexerStore>>,
    provider: &impl Provider,
    op: &OperationRow,
    first: &FirstSend,
    used: Option<u64>,
) -> Seen {
    match used {
        None => return Seen::Unread,
        Some(count) if count <= first.nonce && instead_of::is_noted(&op.detail_json) => {
            return Seen::TakenBack;
        }
        Some(count) if count <= first.nonce => return Seen::Waiting,
        Some(_) => {}
    }
    match first_send::mined_among(provider, &first.hashes).await {
        Err(()) => return Seen::Unread,
        Ok(Some(landed)) => return Seen::Mined(landed),
        Ok(None) => {}
    }
    match instead_of::look(
        provider,
        &first.chain,
        first.from,
        first.nonce,
        &first.instead_of,
        "",
    )
    .await
    {
        Earlier::Final(won) => return Seen::EarlierWon(won),
        // Mined, so this send isn't: only what is final is written down.
        Earlier::Mined(_) => return Seen::Waiting,
        Earlier::Unread => return Seen::Unread,
        Earlier::NotMined => {}
    }
    used_by_what(store, provider, op, first).await
}

/// The read-only build doesn't ask what else used the nonce, so it changes nothing here.
#[cfg(not(feature = "write"))]
async fn used_by_what(
    _: &Arc<Mutex<IndexerStore>>,
    _: &impl Provider,
    _: &OperationRow,
    _: &FirstSend,
) -> Seen {
    Seen::Unread
}

/// None of the known hashes was mined: whether another send of Orbit's used the nonce.
#[cfg(feature = "write")]
async fn used_by_what(
    store: &Arc<Mutex<IndexerStore>>,
    provider: &impl Provider,
    op: &OperationRow,
    first: &FirstSend,
) -> Seen {
    let other = match crate::writes::same_number::other_at_number(store, provider, op, first).await
    {
        Ok(Some(other)) => other,
        Ok(None) => return Seen::Unclear,
        Err(_) => return Seen::Unread,
    };
    // Until that is final, the network can still take it back and mine this one.
    match instead_of::look(
        provider,
        &first.chain,
        first.from,
        first.nonce,
        &[other],
        "",
    )
    .await
    {
        Earlier::Final(_) => Seen::Replaced,
        Earlier::Mined(_) => Seen::Waiting,
        Earlier::Unread | Earlier::NotMined => Seen::Unread,
    }
}

/// What a watched send became.
struct Became {
    status: &'static str,
    reason_code: &'static str,
    reason: String,
    landed: Option<Landed>,
}

/// Writes what `op` became, with its amount counting again, in one step. False when the row
/// changed meanwhile or nothing could be written.
fn reopen(
    store: &Mutex<IndexerStore>,
    op: &OperationRow,
    first: &FirstSend,
    became: Became,
    now: i64,
) -> bool {
    let status = became.status;
    let new = OperationRow {
        status: status.into(),
        reason_code: Some(became.reason_code.into()),
        reason: Some(became.reason),
        remediation: None,
        tx_hash: became.landed.map(|l| format!("{:?}", l.hash)),
        detail_json: first_send::reopened(
            &op.detail_json,
            &FirstSend {
                counted: false,
                ..first.clone()
            },
            became.landed,
        ),
        updated_unix: now,
        ..op.clone()
    };
    let written = store.lock().unwrap().atomically(|s| {
        if !s.replace_operation_if_unchanged(op, &new)? {
            return Ok(false);
        }
        // An amount held for now may be another version's than the one that was mined. One that
        // was never given back (a person recorded it as not sent) has no other: it stays.
        let amount = first.amount_of(became.landed.map(|l| l.hash));
        if became.landed.is_some() && amount.is_some() {
            s.release_spend(&op.machine, &op.id, now)?;
        }
        if status != st::REVERTED
            && !s.amount_counts(&op.machine, &op.id)?
            && let Some(amount) = amount
        {
            s.record_spend(&SpendRow {
                ts_unix: now,
                ..amount.clone()
            })?;
        }
        settle_reservation_checked(s, &op.machine, &op.id, status)?;
        s.record_attempt(
            &op.id,
            now,
            status,
            new.reason_code.as_deref(),
            new.reason.as_deref(),
        )?;
        Ok(true)
    });
    match written {
        Ok(done) => done,
        Err(error) => {
            tracing::warn!(op = %op.id, %error, "a late send could not be recorded; tried again on the next pass");
            false
        }
    }
}

/// The send went through after all: its operation gets the network's result.
pub(crate) fn record_mined(
    store: &Mutex<IndexerStore>,
    op: &OperationRow,
    first: &FirstSend,
    landed: Landed,
    now: i64,
) -> bool {
    let Landed { hash, success, .. } = landed;
    // A transfer between networks isn't done with its source transaction: the pass that follows
    // rebuilds its record from the receipt.
    let status = match (success, op.kind.as_str()) {
        (false, _) => st::REVERTED,
        (true, "bridge") => st::PENDING,
        (true, _) => st::EXECUTED,
    };
    let reason = format!(
        "{LANDED} (tx {hash:?}){}",
        if success {
            "."
        } else {
            " and failed: nothing moved."
        }
    );
    let became = Became {
        status,
        reason_code: "arrived_late",
        reason,
        landed: Some(landed),
    };
    reopen(store, op, first, became, now)
}

/// `op` once the earlier transfer it was sent in place of used the nonce: the row says so, for the
/// person and the agent, also when nobody asks for the action again.
fn earlier_won(op: &OperationRow, won: &Won, now: i64) -> Option<OperationRow> {
    let (detail_json, reason) = instead_of::ended(&op.detail_json, won)?;
    Some(OperationRow {
        // Its status stays: a row the person or its age cleared stays cleared.
        reason_code: Some(instead_of::CODE.into()),
        reason: Some(reason),
        remediation: None,
        detail_json,
        updated_unix: now,
        ..op.clone()
    })
}

/// The row with `first` as what is known now, or without a watched send (`None`).
fn note(store: &IndexerStore, op: &OperationRow, first: Option<&FirstSend>) -> Result<bool> {
    let detail = match first {
        Some(first) => first_send::updated(&op.detail_json, first),
        None => first_send::over(&op.detail_json),
    };
    let Some(detail_json) = detail else {
        return Ok(false);
    };
    let new = OperationRow {
        detail_json,
        ..op.clone()
    };
    store.replace_operation_if_unchanged(op, &new)
}

/// The nonce is used and nothing shows by what. True once that held for the whole wait, and the
/// operation is open for a check; before that the first look is noted.
fn unclear(store: &Mutex<IndexerStore>, op: &OperationRow, first: &FirstSend, now: i64) -> bool {
    if op.status == st::MANUAL_CHECK_REQUIRED {
        return false;
    }
    match first.taken_since {
        None => {
            let noted = FirstSend {
                taken_since: Some(now),
                ..first.clone()
            };
            if let Err(error) = note(&store.lock().unwrap(), op, Some(&noted)) {
                tracing::warn!(op = %op.id, %error, "a used nonce could not be noted");
            }
            false
        }
        Some(since) if now - since < NONCE_UNCONSUMED_CONFIRM_S => false,
        Some(_) => reopen(
            store,
            op,
            first,
            Became {
                status: st::MANUAL_CHECK_REQUIRED,
                reason_code: "first_send_may_have_landed",
                reason: format!("{TAKEN} (nonce {})", first.nonce),
                landed: None,
            },
            now,
        ),
    }
}

/// Each watched send with what the network shows, one count per wallet and network.
async fn look_at_all(
    store: &Arc<Mutex<IndexerStore>>,
    providers: &Providers,
    rows: Vec<(OperationRow, FirstSend)>,
    into: &Mutex<Vec<(OperationRow, FirstSend, Seen)>>,
) {
    let mut counts: HashMap<(Address, String), Option<u64>> = HashMap::new();
    for (op, first) in rows {
        let seen = match providers.get(&first.chain) {
            Err(_) => Seen::Unread,
            Ok(provider) => {
                let wallet = (first.from, first.chain.clone());
                let used = match counts.get(&wallet) {
                    Some(used) => *used,
                    None => {
                        let used = provider.get_transaction_count(first.from).await.ok();
                        counts.insert(wallet, used);
                        used
                    }
                };
                look(store, provider, &op, &first, used).await
            }
        };
        into.lock().unwrap().push((op, first, seen));
    }
}

/// The reconcile pass's watch.
pub(crate) async fn watch(store: &Arc<Mutex<IndexerStore>>, providers: &Providers, now: i64) {
    static LAST: AtomicI64 = AtomicI64::new(0);
    let last = LAST.swap(now, Ordering::Relaxed);
    let mut rows = watched(store);
    rows.retain(|(op, _)| due(op.created_unix, last, now));
    let seen = Mutex::new(Vec::new());
    look_at_all(store, providers, rows, &seen).await;
    for (op, first, seen) in seen.into_inner().unwrap() {
        match seen {
            Seen::Mined(landed) => {
                record_mined(store, &op, &first, landed, now);
            }
            Seen::Unclear => {
                unclear(store, &op, &first, now);
            }
            // An amount counted for now is taken off by the next action that spends, under the
            // budget lock: a retry of the same key may be using it right now.
            Seen::Replaced if !first.counted && op.status != st::MANUAL_CHECK_REQUIRED => {
                if let Err(error) = note(&store.lock().unwrap(), &op, None) {
                    tracing::warn!(op = %op.id, %error, "a replaced send could not be noted");
                }
            }
            Seen::EarlierWon(won) if !first.counted && op.status != st::MANUAL_CHECK_REQUIRED => {
                let Some(new) = earlier_won(&op, &won, now) else {
                    continue;
                };
                if let Err(error) = store
                    .lock()
                    .unwrap()
                    .replace_operation_if_unchanged(&op, &new)
                {
                    tracing::warn!(op = %op.id, %error, "an action an earlier transfer ended could not be noted");
                }
            }
            Seen::TakenBack => {
                let Some(new) = instead_of::taken_back(&op, now) else {
                    continue;
                };
                if let Err(error) = store
                    .lock()
                    .unwrap()
                    .replace_operation_if_unchanged(&op, &new)
                {
                    tracing::warn!(op = %op.id, %error, "a send that is open again could not be noted");
                }
            }
            Seen::EarlierWon(_) | Seen::Replaced | Seen::Waiting | Seen::Unread => {}
        }
    }
}

/// Whether an action looks at late sends before its limits: only one that spends. A close, or
/// anything else that reduces, never waits for these reads.
#[cfg(feature = "write")]
pub(crate) fn asked_by(classification: &str, declared_exit: bool) -> bool {
    classification == "increase" && !declared_exit
}

/// Right before the limits of an action that spends are decided, under the budget lock: a send
/// that arrived counts, and one that can't be read counts for this action. True when something
/// changed, so the limits must be read again. `own` is the action's own key.
#[cfg(feature = "write")]
pub(crate) async fn before_limits(
    store: &Arc<Mutex<IndexerStore>>,
    providers: &Providers,
    own: &str,
    now: i64,
) -> bool {
    let mut rows = watched(store);
    rows.retain(|(op, _)| op.id != own);
    if rows.is_empty() {
        return false;
    }
    let mut unread = rows.clone();
    let seen = Mutex::new(Vec::new());
    let _ = tokio::time::timeout(BEFORE_LIMITS, look_at_all(store, providers, rows, &seen)).await;
    let mut seen = seen.into_inner().unwrap();
    unread.retain(|(op, _)| !seen.iter().any(|(done, _, _)| done.id == op.id));
    seen.extend(
        unread
            .into_iter()
            .map(|(op, first)| (op, first, Seen::Unread)),
    );
    let mut changed = false;
    for (op, first, seen) in seen {
        changed |= match seen {
            Seen::Mined(landed) => record_mined(store, &op, &first, landed, now),
            // It counts already.
            _ if op.status == st::MANUAL_CHECK_REQUIRED => false,
            Seen::Waiting | Seen::TakenBack if first.counted => {
                stop_counting(store, &op, Some(&first))
            }
            Seen::Waiting | Seen::TakenBack => false,
            // What the person is told is noted by the next pass, once this no longer counts.
            Seen::EarlierWon(_) if first.counted => stop_counting(
                store,
                &op,
                Some(&FirstSend {
                    counted: false,
                    ..first.clone()
                }),
            ),
            Seen::EarlierWon(_) => false,
            Seen::Replaced => stop_counting(store, &op, None),
            Seen::Unclear => unclear(store, &op, &first, now) || count_for_now(store, &op.id, now),
            Seen::Unread => count_for_now(store, &op.id, now),
        };
    }
    changed
}

/// Takes an amount that counted for now off again. `first`: still watched; `None`: it's over.
#[cfg(feature = "write")]
fn stop_counting(
    store: &Mutex<IndexerStore>,
    op: &OperationRow,
    first: Option<&FirstSend>,
) -> bool {
    let counted = first_send::of(op).is_some_and(|f| f.counted);
    let first = first.map(|f| FirstSend {
        counted: false,
        taken_since: None,
        ..f.clone()
    });
    let done = store.lock().unwrap().atomically(|s| {
        if !note(s, op, first.as_ref())? {
            return Ok(false);
        }
        if counted {
            s.discard_policy_reservation(&op.machine, &op.id)?;
        }
        Ok(counted)
    });
    done.unwrap_or(false)
}

/// Holds the amount of a send that couldn't be read. The row is read again: [`unclear`] may have
/// noted something on it.
#[cfg(feature = "write")]
fn count_for_now(store: &Mutex<IndexerStore>, id: &str, now: i64) -> bool {
    let held = store.lock().unwrap().atomically(|s| {
        let Some(op) = s.get_operation(id)? else {
            return Ok(false);
        };
        let Some(first) = first_send::of(&op) else {
            return Ok(false);
        };
        let Some(amount) = &first.released else {
            return Ok(false);
        };
        if s.amount_counts(&op.machine, &op.id)? {
            return Ok(false);
        }
        let counted = FirstSend {
            counted: true,
            ..first.clone()
        };
        if !note(s, &op, Some(&counted))? {
            return Ok(false);
        }
        s.reserve_policy(&SpendRow {
            ts_unix: now,
            ..amount.clone()
        })?;
        Ok(true)
    });
    match held {
        Ok(held) => held,
        Err(error) => {
            tracing::warn!(op = id, %error, "an unread send's amount could not be held");
            false
        }
    }
}
