//! Results of sends that went out but could not be written to `executions`.
//!
//! Until the write works, every read here finds them all the same: a repeat of the key gets the
//! real result, the order check knows the order as Orbit's, and a balance read before the send is
//! known to be old. A copy goes on the send's own operation row, so a restart loses nothing.
use rusqlite::params;

use super::{ExecutionRow, IndexerStore};
use crate::error::{Error, Result};

fn failed(e: rusqlite::Error) -> Error {
    Error::Internal(eyre::eyre!(
        "{}",
        crate::redact::scrub(&format!("unsaved result: {e}"))
    ))
}

impl IndexerStore {
    /// Keeps `row`, which could not be saved. True when its copy is on the operation row too, so
    /// that it survives a restart.
    pub(crate) fn keep_unsaved(&self, row: &ExecutionRow) -> bool {
        self.unsaved
            .borrow_mut()
            .insert(row.idempotency_key.clone(), row.clone());
        self.copy_unsaved(&row.idempotency_key)
    }

    /// Writes the copy of an unsaved result onto its operation row, after anything rewrote that.
    pub(super) fn copy_unsaved(&self, key: &str) -> bool {
        let Some(text) = self
            .unsaved
            .borrow()
            .get(key)
            .and_then(|row| serde_json::to_string(row).ok())
        else {
            return false;
        };
        let written = self.conn.execute(
            "UPDATE operations SET detail_json = json_set(detail_json, '$.unsaved_execution', json(?2)) \
             WHERE id = ?1 AND json_valid(detail_json)",
            params![key, text],
        );
        matches!(written, Ok(1))
    }

    pub(super) fn unsaved_execution(&self, key: &str) -> Option<ExecutionRow> {
        self.unsaved.borrow().get(key).cloned()
    }

    /// The unsaved results `wanted` picks.
    pub(super) fn unsaved_where(
        &self,
        wanted: impl Fn(&ExecutionRow) -> bool,
    ) -> Vec<ExecutionRow> {
        let kept = self.unsaved.borrow();
        kept.values().filter(|row| wanted(row)).cloned().collect()
    }

    /// `rows` with the unsaved results `wanted` picks, newest first, at most `limit`.
    pub(super) fn with_unsaved(
        &self,
        mut rows: Vec<ExecutionRow>,
        limit: u32,
        wanted: impl Fn(&ExecutionRow) -> bool,
    ) -> Vec<ExecutionRow> {
        let more = self.unsaved_where(wanted);
        if more.is_empty() {
            return rows;
        }
        rows.extend(more);
        rows.sort_by(|a, b| (b.ts_unix, &b.idempotency_key).cmp(&(a.ts_unix, &a.idempotency_key)));
        rows.truncate(limit as usize);
        rows
    }

    /// Changes an unsaved result in place. False when `key` has none.
    pub(super) fn change_unsaved(&self, key: &str, change: impl FnOnce(&mut ExecutionRow)) -> bool {
        match self.unsaved.borrow_mut().get_mut(key) {
            Some(row) => change(row),
            None => return false,
        }
        self.copy_unsaved(key);
        true
    }

    /// Whether `key` has an unsaved result that never settled.
    pub(super) fn unsaved_unsettled(&self, key: &str) -> bool {
        self.unsaved_execution(key).is_some_and(|row| {
            matches!(
                row.status.as_str(),
                "pending" | "unknown_broadcast" | "dropped" | "lost"
            )
        })
    }

    /// Drops an unsaved result with its copy.
    pub(super) fn forget_unsaved(&self, key: &str) -> Result<()> {
        self.remove_copy(key)?;
        self.unsaved.borrow_mut().remove(key);
        Ok(())
    }

    fn remove_copy(&self, key: &str) -> Result<()> {
        self.conn
            .execute(
                "UPDATE operations SET detail_json = json_remove(detail_json, '$.unsaved_execution') \
                 WHERE id = ?1 AND json_valid(detail_json)",
                params![key],
            )
            .map_err(failed)?;
        Ok(())
    }

    /// Tries again to save what could not be saved. Returns how many it saved.
    pub fn save_unsaved(&self) -> usize {
        let rows = self.unsaved_where(|_| true);
        let mut saved = 0;
        for row in rows {
            if self.save_copy(&row).is_ok() {
                self.unsaved.borrow_mut().remove(&row.idempotency_key);
                saved += 1;
            }
        }
        saved
    }

    /// After a start: the copies an earlier process left. One that can't be saved now is kept as
    /// unsaved again.
    pub(super) fn restore_unsaved(&self) -> Result<()> {
        let copies: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT json_extract(detail_json, '$.unsaved_execution') FROM operations \
                     WHERE detail_json LIKE '%\"unsaved_execution\"%' AND json_valid(detail_json) \
                       AND json_type(detail_json, '$.unsaved_execution') = 'object'",
                )
                .map_err(failed)?;
            let rows = stmt.query_map([], |r| r.get(0)).map_err(failed)?;
            rows.collect::<rusqlite::Result<_>>().map_err(failed)?
        };
        for copy in copies {
            let Ok(row) = serde_json::from_str::<ExecutionRow>(&copy) else {
                tracing::warn!("an unsaved result on an operation row could not be read");
                continue;
            };
            if self.save_copy(&row).is_err() {
                self.keep_unsaved(&row);
            }
        }
        Ok(())
    }

    /// Saves `row` unless the key has its result by now, and takes the copy off its operation row.
    fn save_copy(&self, row: &ExecutionRow) -> Result<()> {
        self.atomically(|s| {
            let there: bool = s
                .conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM executions WHERE idempotency_key = ?1)",
                    params![row.idempotency_key],
                    |r| r.get(0),
                )
                .map_err(failed)?;
            if !there {
                s.insert_execution(row)?;
            }
            s.remove_copy(&row.idempotency_key)
        })
    }
}
