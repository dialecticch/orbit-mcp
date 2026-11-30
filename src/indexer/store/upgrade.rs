//! Store helpers for the 0.1.1 upgrade of 0.1.0 state (`crate::upgrade_011`).
//! Rows leave the live ledger only by being MOVED (to the rehearsal ledger)
//! or released with a recorded event; the caller copies before it removes.
use super::*;

/// How a `tx_hash`/`ref_id` column is matched: a 32-byte hex hash ignoring
/// hex case, anything else (keys, `bridge:<key>:sent` markers) exactly.
fn ref_match(column: &str, value: &str) -> String {
    if crate::chain::is_tx_hash(value) {
        format!("{column} = ?1 COLLATE NOCASE")
    } else {
        format!("{column} = ?1")
    }
}

impl IndexerStore {
    /// Map Hyperliquid account-change words the reliability taxonomy does not
    /// know (`confirmed`, `submitted`, `rejected`) onto the known words, so
    /// such rows no longer read as `notify`. Idempotent: once mapped, no row
    /// matches.
    pub(super) fn upgrade_hyperliquid_account_statuses(&self) -> Result<usize> {
        use crate::reliability::{reason_code, status};
        let mut changed = 0;
        for (sql, what) in [
            (
                format!(
                    "UPDATE operations SET status = '{}' WHERE kind = 'hyperliquid_account_action' AND status = 'confirmed'",
                    status::EXECUTED
                ),
                "confirmed",
            ),
            (
                format!(
                    "UPDATE operations SET status = '{}', reason_code = COALESCE(reason_code, '{}') WHERE kind = 'hyperliquid_account_action' AND status = 'submitted'",
                    status::PENDING,
                    reason_code::ACCOUNT_CHANGE_NOT_READ_BACK
                ),
                "submitted",
            ),
            (
                format!(
                    "UPDATE operations SET status = '{}', reason_code = COALESCE(reason_code, 'rejected') WHERE kind = 'hyperliquid_account_action' AND status = 'rejected'",
                    status::PRECONDITION_MISSING
                ),
                "rejected",
            ),
        ] {
            changed += self.conn.execute(&sql, []).map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("hyperliquid status upgrade ({what}): {e}"))
                ))
            })?;
        }
        Ok(changed)
    }

    /// Tests only: run raw SQL (e.g. drop a table to force read errors).
    #[cfg(test)]
    pub(crate) fn exec_for_test(&self, sql: &str) -> Result<()> {
        self.conn.execute_batch(sql).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("test sql: {e}"))
            ))
        })
    }

    /// Remove and return an `executions` row (the upgrade moves practice
    /// results to the rehearsal ledger so they cannot answer a live key).
    pub fn take_execution(&self, key: &str) -> Result<Option<ExecutionRow>> {
        let row = self.get_execution(key)?;
        if row.is_some() {
            self.conn
                .execute(
                    "DELETE FROM executions WHERE idempotency_key = ?1",
                    params![key],
                )
                .map_err(|e| {
                    Error::Internal(eyre::eyre!(
                        "{}",
                        crate::redact::scrub(&format!("take execution: {e}"))
                    ))
                })?;
        }
        Ok(row)
    }

    pub fn bleed_observations_for_ref(&self, ref_id: &str) -> Result<Vec<BleedObsRow>> {
        let mut stmt = self
            .conn
            .prepare(
                &format!(
                    "SELECT machine, ts_unix, ref_id, kind, realized_loss_raw, max_allowed_loss_raw, detail_json \
                     FROM bleed_observations WHERE {}",
                    ref_match("ref_id", ref_id)
                ),
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare bleed obs by ref: {e}")))))?;
        let rows = stmt
            .query_map(params![ref_id], |r| {
                Ok(BleedObsRow {
                    machine: r.get(0)?,
                    ts_unix: r.get(1)?,
                    ref_id: r.get(2)?,
                    kind: r.get(3)?,
                    realized_loss_raw: r.get(4)?,
                    max_allowed_loss_raw: r.get(5)?,
                    detail_json: r.get(6)?,
                })
            })
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query bleed obs by ref: {e}"))
                ))
            })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("read bleed obs by ref: {e}"))
            ))
        })
    }

    pub fn delete_bleed_observations_for_ref(&self, ref_id: &str) -> Result<usize> {
        self.conn
            .execute(
                &format!(
                    "DELETE FROM bleed_observations WHERE {}",
                    ref_match("ref_id", ref_id)
                ),
                params![ref_id],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("delete bleed obs: {e}"))
                ))
            })
    }

    /// Every event row for `tx_hash` (any machine).
    pub fn events_by_tx(&self, tx_hash: &str) -> Result<Vec<EventRow>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT machine, block, tx_hash, log_index, kind, initiator, payload_json, ts_unix \
                     FROM events WHERE {}",
                ref_match("tx_hash", tx_hash)
            ))
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("prepare events by tx: {e}"))
                ))
            })?;
        let rows = stmt
            .query_map(params![tx_hash], |r| {
                Ok(EventRow {
                    machine: r.get(0)?,
                    block: r.get::<_, i64>(1)? as u64,
                    tx_hash: r.get(2)?,
                    log_index: r.get::<_, i64>(3)? as u64,
                    kind: r.get(4)?,
                    initiator: r.get(5)?,
                    payload_json: r.get(6)?,
                    ts_unix: r.get(7)?,
                })
            })
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query events by tx: {e}"))
                ))
            })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("read events by tx: {e}"))
            ))
        })
    }

    /// Whether the ledger holds anything a 0.1.0 upgrade rule could concern
    /// from before `ts`: an operation, a budget hold, or an open review.
    pub fn has_rows_before(&self, ts: i64) -> Result<bool> {
        self.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM operations WHERE created_unix < ?1) \
                 OR EXISTS(SELECT 1 FROM policy_reservations WHERE ts_unix < ?1) \
                 OR EXISTS(SELECT 1 FROM pending_confirmations \
                           WHERE status IN ('pending', 'executing') AND created_unix < ?1)",
                params![ts],
                |r| r.get(0),
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("rows before: {e}"))
                ))
            })
    }

    /// Event rows for `tx_hash` on one machine only.
    pub fn events_by_tx_on(&self, machine: &str, tx_hash: &str) -> Result<Vec<EventRow>> {
        Ok(self
            .events_by_tx(tx_hash)?
            .into_iter()
            .filter(|e| e.machine == machine)
            .collect())
    }

    /// Delete the event rows for `tx_hash` on one machine; returns the
    /// (machine, block) of each.
    pub fn delete_events_by_tx_on(
        &self,
        machine: &str,
        tx_hash: &str,
    ) -> Result<Vec<(String, u64)>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "DELETE FROM events WHERE {} AND machine = ?2 RETURNING machine, block",
                ref_match("tx_hash", tx_hash)
            ))
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("prepare delete events: {e}"))
                ))
            })?;
        let rows = stmt
            .query_map(params![tx_hash, machine], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
            })
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("delete events: {e}"))
                ))
            })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("delete events rows: {e}"))
            ))
        })
    }

    /// Breaker losses recorded under `ref_id` on one machine only.
    pub fn bleed_observations_for_ref_on(
        &self,
        machine: &str,
        ref_id: &str,
    ) -> Result<Vec<BleedObsRow>> {
        Ok(self
            .bleed_observations_for_ref(ref_id)?
            .into_iter()
            .filter(|o| o.machine == machine)
            .collect())
    }

    pub fn delete_bleed_observations_for_ref_on(
        &self,
        machine: &str,
        ref_id: &str,
    ) -> Result<usize> {
        self.conn
            .execute(
                &format!(
                    "DELETE FROM bleed_observations WHERE {} AND machine = ?2",
                    ref_match("ref_id", ref_id)
                ),
                params![ref_id, machine],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("delete bleed obs: {e}"))
                ))
            })
    }

    /// Whether any event row carries this `tx_hash` (the upgrade's markers).
    pub fn has_event_tx(&self, tx_hash: &str) -> Result<bool> {
        self.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE tx_hash = ?1)",
                params![tx_hash],
                |r| r.get(0),
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("event marker: {e}"))
                ))
            })
    }

    /// Delete every event row for `tx_hash`; returns the (machine, block) of each.
    pub fn delete_events_by_tx(&self, tx_hash: &str) -> Result<Vec<(String, u64)>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "DELETE FROM events WHERE {} RETURNING machine, block",
                ref_match("tx_hash", tx_hash)
            ))
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("prepare delete events: {e}"))
                ))
            })?;
        let rows = stmt
            .query_map(params![tx_hash], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
            })
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("delete events: {e}"))
                ))
            })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("delete events rows: {e}"))
            ))
        })
    }

    /// Open reviews (`pending`, or `executing` left by a process that died)
    /// recorded for `target`.
    pub fn pending_reviews_targeting(&self, target: &str) -> Result<Vec<PendingConfirmation>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, machine, call_spec_json, summary_json, sim_json, reason, initiator, created_unix, expires_unix, status, result_json, mode, resolve_after, target \
                 FROM pending_confirmations WHERE status IN ('pending', 'executing') AND target = ?1",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare reviews: {e}")))))?;
        let rows = stmt
            .query_map(params![target], pending_from_row)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query reviews: {e}"))
                ))
            })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("read reviews: {e}"))
            ))
        })
    }

    pub fn all_policy_reservations(&self) -> Result<Vec<SpendRow>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT machine, ts_unix, kind, notional_raw, ref_id, recipient FROM policy_reservations",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare holds: {e}")))))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(SpendRow {
                    machine: r.get(0)?,
                    ts_unix: r.get(1)?,
                    kind: r.get(2)?,
                    notional_raw: r.get(3)?,
                    ref_id: r.get(4)?,
                    recipient: r.get(5)?,
                })
            })
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query holds: {e}"))
                ))
            })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("read holds: {e}"))
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> IndexerStore {
        IndexerStore::open(Path::new(":memory:")).unwrap()
    }

    // Real 32-byte hashes: only those match ignoring hex case.
    const TX_A: &str = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const TX_A_UPPER: &str = "0xAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const TX_B: &str = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn take_execution_moves_the_row_out() {
        let s = store();
        s.conn.execute("INSERT INTO executions(idempotency_key,machine,initiator,sim_receipt_id,status,decoded_events_json,result_json,ts_unix) VALUES('k','m','agent','sim','success','[]','{}',1)", []).unwrap();
        assert_eq!(s.take_execution("k").unwrap().unwrap().idempotency_key, "k");
        assert!(s.get_execution("k").unwrap().is_none());
        assert!(s.take_execution("k").unwrap().is_none());
    }

    /// A hash matches ignoring hex case; a key or marker
    /// matches exactly (never another case of it).
    #[test]
    fn a_hash_ignores_case_and_a_marker_matches_exactly() {
        let s = store();
        let lower = format!("0x{}", "ab".repeat(32));
        let upper = lower.to_ascii_uppercase().replacen("0X", "0x", 1);
        for tx in [lower.as_str(), "bridge:k:sent", "bridge:K:sent"] {
            s.insert_event(&EventRow {
                machine: "m".into(),
                block: 1,
                tx_hash: tx.into(),
                log_index: 0,
                kind: "X".into(),
                initiator: "agent".into(),
                payload_json: "{}".into(),
                ts_unix: None,
            })
            .unwrap();
        }
        assert_eq!(s.events_by_tx(&upper).unwrap().len(), 1);
        assert_eq!(s.delete_events_by_tx("bridge:k:sent").unwrap().len(), 1);
        assert!(s.has_event_tx("bridge:K:sent").unwrap());
    }

    #[test]
    fn deleting_events_by_tx_reports_machine_and_block() {
        let s = store();
        for (tx, block) in [(TX_A, 50u64), (TX_A, 51), (TX_B, 60)] {
            s.insert_event(&EventRow {
                machine: "m".into(),
                block,
                tx_hash: tx.into(),
                log_index: block,
                kind: "Swap".into(),
                initiator: "agent".into(),
                payload_json: "{}".into(),
                ts_unix: None,
            })
            .unwrap();
        }
        assert_eq!(s.events_by_tx(TX_A_UPPER).unwrap().len(), 2);
        assert!(s.has_event_tx(TX_B).unwrap());
        let mut gone = s.delete_events_by_tx(TX_A).unwrap();
        gone.sort();
        assert_eq!(gone, vec![("m".to_string(), 50), ("m".to_string(), 51)]);
        assert_eq!(s.events_between("m", 0, u64::MAX, 10).unwrap().len(), 1);
    }

    #[test]
    fn bleed_observations_and_reservations_are_listed_and_removed_by_ref() {
        let s = store();
        s.insert_bleed_observation(&BleedObsRow {
            machine: "m".into(),
            ts_unix: 1,
            ref_id: TX_A.into(),
            kind: "swap".into(),
            realized_loss_raw: "1".into(),
            max_allowed_loss_raw: "1".into(),
            detail_json: "{}".into(),
        })
        .unwrap();
        assert_eq!(s.bleed_observations_for_ref(TX_A_UPPER).unwrap().len(), 1);
        assert_eq!(s.delete_bleed_observations_for_ref(TX_A).unwrap(), 1);
        s.reserve_policy(&SpendRow {
            machine: "m".into(),
            ts_unix: 5,
            kind: "increase".into(),
            notional_raw: "7".into(),
            ref_id: "r".into(),
            recipient: None,
        })
        .unwrap();
        assert_eq!(s.all_policy_reservations().unwrap()[0].ref_id, "r");
    }

    #[test]
    fn a_failed_atomic_step_changes_nothing() {
        let s = store();
        let r: Result<()> = s.atomically(|g| {
            g.set_flag("x", "1")?;
            Err(Error::Internal(eyre::eyre!("boom")))
        });
        assert!(r.is_err());
        assert_eq!(s.get_flag("x").unwrap(), None);
    }
}
