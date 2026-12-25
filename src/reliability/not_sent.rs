//! Whether a failed attempt is over: nothing of it can still reach the network.
//!
//! One rule for the open list, `health_check`, the week-long settle and disconnecting a wallet.
//! "Not found" is never proof. What is:
//! - nothing was signed: a send first writes its row with its number, and every later refusal of
//!   the same key keeps that number ([`first_send`]), so a row without one had no send;
//! - or the number was used for good by another transaction ([`first_send::NUMBER_USED`]).
//!
//! A row can lack a number while its attempt history still names an earlier send: such a row isn't
//! proven. Neither is an `rpc_unavailable` row by itself: only [`first_send::NOTHING_SIGNED`]
//! shows it for that status.
use serde_json::Value;

use super::{CALLER_KINDS, first_send, never_reached_chain, status as st};
use crate::error::Result;
use crate::indexer::IndexerStore;
use crate::indexer::store::{OperationQuery, OperationRow};

/// Said on a row whose send may still arrive.
pub const MAY_ARRIVE: &str = "This may still arrive, so Orbit keeps watching it. It closes by itself once it has arrived, or once another transaction has used its number for good.";
/// Said on a row that nothing shows to be over.
pub const NOT_SHOWN: &str = "Orbit can't rule out that something was sent for this, so it stays listed until the wallet's owner clears it.";

/// Attempts that say something may have been sent.
fn may_have_sent(status: &str) -> bool {
    !matches!(
        status,
        st::SIM_FAILED
            | st::PRECONDITION_MISSING
            | st::POLICY_DENIED
            | st::REVIEW_EXPIRED
            | st::RPC_UNAVAILABLE
            | st::SETTLED
    )
}

/// Is it shown that nothing of this attempt can arrive? Only for the rows of the agent's own
/// action calls: other work keeps its sends elsewhere. An unreadable row or history shows nothing.
pub fn is_over(store: &IndexerStore, row: &OperationRow) -> bool {
    if !CALLER_KINDS.contains(&row.kind.as_str())
        || row.tx_hash.is_some()
        || !(never_reached_chain(&row.status) || row.status == st::RPC_UNAVAILABLE)
        || first_send::of(row).is_some()
    {
        return false;
    }
    let Ok(Value::Object(detail)) = serde_json::from_str::<Value>(&row.detail_json) else {
        return false;
    };
    if detail.get(first_send::NUMBER_USED) == Some(&Value::Bool(true)) {
        return true;
    }
    let shown = match row.status.as_str() {
        st::RPC_UNAVAILABLE => detail.get(first_send::NOTHING_SIGNED) == Some(&Value::Bool(true)),
        // With its number on the row, `first_send::of` already read that nothing was signed.
        st::NEVER_BROADCAST => detail.contains_key("broadcast_probe"),
        _ => true,
    };
    shown
        && store
            .attempts(&row.id)
            .is_ok_and(|all| !all.iter().any(|a| may_have_sent(&a.status)))
}

/// Why a failed attempt is still listed, for its reader. `None` for every other row.
pub fn why_open(store: &IndexerStore, row: &OperationRow) -> Option<&'static str> {
    if !CALLER_KINDS.contains(&row.kind.as_str())
        || row.tx_hash.is_some()
        || !(never_reached_chain(&row.status) || row.status == st::RPC_UNAVAILABLE)
        || is_over(store, row)
    {
        return None;
    }
    Some(if first_send::of(row).is_some() {
        MAY_ARRIVE
    } else {
        NOT_SHOWN
    })
}

/// How many operations are open: what `list_incomplete_operations` lists over all time.
pub fn open_operations(store: &IndexerStore) -> Result<u64> {
    let rows = store.operations_page(OperationQuery {
        since: 0,
        limit: u32::MAX,
        incomplete_only: true,
        ..Default::default()
    })?;
    Ok(rows.iter().filter(|row| !is_over(store, row)).count() as u64)
}
