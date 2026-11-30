//! Settles failed attempts that can no longer run, a week after they failed or when the user clears them.
//!
//! Settling changes the status only: the row keeps its reason and time, and the previous
//! status is appended to its attempt history first.

use crate::indexer::IndexerStore;
use crate::indexer::store::{OperationQuery, OperationRow};

use super::status as st;

/// How long a failed attempt stays in the incomplete list before it settles.
pub const SETTLE_AFTER_S: i64 = 7 * 24 * 3600;

/// Failed for good: nothing is in flight and no resolver can change it.
/// `manual_check_required` and every in-flight status are deliberately not
/// here: those still need someone, or may still land.
pub fn is_settleable(status: &str) -> bool {
    matches!(
        status,
        st::PRECONDITION_MISSING
            | st::POLICY_DENIED
            | st::SIM_FAILED
            | st::REVIEW_EXPIRED
            | st::RPC_UNAVAILABLE
            | st::NEVER_BROADCAST
            | st::REVERTED
    )
}

/// Status of a row the user cleared; Activity shows it as cleared.
pub const CLEARED_BY_OWNER: &str = "cleared_by_owner";

fn settle_row(store: &IndexerStore, row: &OperationRow, now: i64) -> crate::error::Result<bool> {
    settle_row_marked(store, row, now, None)
}

fn settle_row_marked(
    store: &IndexerStore,
    row: &OperationRow,
    now: i64,
    mark: Option<&str>,
) -> crate::error::Result<bool> {
    let settled = OperationRow {
        status: st::SETTLED.to_string(),
        remediation: mark.map(str::to_string).or_else(|| row.remediation.clone()),
        ..row.clone()
    };
    store.atomically(|s| {
        if !s.replace_operation_if_unchanged(row, &settled)? {
            return Ok(false);
        }
        s.record_attempt(
            &row.id,
            now,
            &row.status,
            row.reason_code.as_deref(),
            row.reason.as_deref(),
        )?;
        Ok(true)
    })
}

/// Settle every failed attempt last updated before `now - SETTLE_AFTER_S`.
/// Returns how many rows settled. Bounded per call; the next tick continues.
pub fn settle_stale(store: &IndexerStore, now: i64) -> crate::error::Result<usize> {
    let cutoff = now - SETTLE_AFTER_S;
    // Keyset from the cutoff down: only rows older than it, newest first.
    let rows = store.operations_page(OperationQuery {
        since: 0,
        before: Some((cutoff, "")),
        limit: 500,
        incomplete_only: true,
        ..Default::default()
    })?;
    let mut settled = 0;
    for row in rows
        .iter()
        .filter(|r| is_settleable(&r.status) && r.updated_unix < cutoff)
    {
        if settle_row(store, row, now)? {
            settled += 1;
        }
    }
    Ok(settled)
}

/// Clears one failed attempt now. `Ok(false)` when the row is not
/// a settleable failure (in flight, done, already settled, or unknown).
pub fn settle_one(store: &IndexerStore, id: &str, now: i64) -> crate::error::Result<bool> {
    match store.get_operation(id)? {
        Some(row) if is_settleable(&row.status) => {
            settle_row_marked(store, &row, now, Some(CLEARED_BY_OWNER))
        }
        _ => Ok(false),
    }
}

/// [`settle_one`] only while the row is still exactly `expected`; `Ok(false)` otherwise.
pub fn settle_one_if(
    store: &IndexerStore,
    expected: &OperationRow,
    now: i64,
) -> crate::error::Result<bool> {
    match store.get_operation(&expected.id)? {
        Some(row)
            if row.status == expected.status
                && row.kind == expected.kind
                && row.machine == expected.machine
                && row.updated_unix == expected.updated_unix
                && row.reason == expected.reason
                && is_settleable(&row.status) =>
        {
            settle_row_marked(store, &row, now, Some(CLEARED_BY_OWNER))
        }
        _ => Ok(false),
    }
}

#[cfg(test)]
#[path = "settle_tests.rs"]
mod tests;
