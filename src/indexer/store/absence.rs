use super::*;

/// Finalized-head evidence that a bridge send never reached its source
/// chain, plus how its close settled the budget and when the watch list last
/// re-checked it. Which rows are closed (and watched) is decided by the
/// operation's own status, never by this table.
#[derive(Debug, Clone, Serialize)]
pub struct AbsenceRow {
    pub op_id: String,
    pub first_finalized: u64,
    pub first_unix: i64,
    pub closed_unix: Option<i64>,
    pub settlement_json: Option<String>,
    pub last_checked_unix: Option<i64>,
    pub checks: u32,
    /// When the sweep last saw this send on the network, and in which
    /// block. Once set, nothing can prove the send absent.
    pub seen_unix: Option<i64>,
    pub seen_block: Option<u64>,
}

const ABSENCE_COLUMNS: &str = "op_id, first_finalized, first_unix, closed_unix, settlement_json, \
     last_checked_unix, checks, seen_unix, seen_block";

fn absence_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AbsenceRow> {
    Ok(AbsenceRow {
        op_id: r.get(0)?,
        first_finalized: r.get::<_, i64>(1)? as u64,
        first_unix: r.get(2)?,
        closed_unix: r.get(3)?,
        settlement_json: r.get(4)?,
        last_checked_unix: r.get(5)?,
        checks: r.get::<_, i64>(6)?.max(0) as u32,
        seen_unix: r.get(7)?,
        seen_block: r.get::<_, Option<i64>>(8)?.map(|b| b.max(0) as u64),
    })
}

fn db(what: &'static str) -> impl Fn(rusqlite::Error) -> Error {
    move |e| {
        Error::Internal(eyre::eyre!(
            "{}",
            crate::redact::scrub(&format!("{what}: {e}"))
        ))
    }
}

/// The settlement a close recorded, as stored on the absence row.
#[derive(Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum StoredSettlement {
    Released,
    Discarded { hold: SpendRow },
    Nothing,
}

impl IndexerStore {
    pub fn absence(&self, op_id: &str) -> Result<Option<AbsenceRow>> {
        self.conn
            .query_row(
                &format!("SELECT {ABSENCE_COLUMNS} FROM bridge_absence WHERE op_id = ?1"),
                params![op_id],
                absence_row,
            )
            .optional()
            .map_err(db("read absence"))
    }

    /// The first absence sighting. A later one never overwrites it.
    pub fn record_absence(&self, op_id: &str, first_finalized: u64, now: i64) -> Result<()> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO bridge_absence (op_id, first_finalized, first_unix) VALUES (?1, ?2, ?3)",
                params![op_id, first_finalized as i64, now],
            )
            .map_err(db("record absence"))?;
        Ok(())
    }

    /// A non-bridge send (a gas route deposit) proven never
    /// on its source network. Only `closed_unix` is set, and only on a row
    /// that was never seen and holds a first slot pass; the caller settles
    /// its own record. Never cleared. `true` when this call closed it.
    pub fn mark_absence_closed(&self, op_id: &str, now: i64) -> Result<bool> {
        let changed = self
            .conn
            .execute(
                "UPDATE bridge_absence SET closed_unix = ?2 WHERE op_id = ?1 AND closed_unix IS NULL \
                 AND seen_unix IS NULL AND first_finalized > 0",
                params![op_id, now],
            )
            .map_err(db("mark absence closed"))?;
        Ok(changed == 1)
    }

    pub fn forget_absence(&self, op_id: &str) -> Result<()> {
        self.conn
            .execute(
                "DELETE FROM bridge_absence WHERE op_id = ?1",
                params![op_id],
            )
            .map_err(db("forget absence"))?;
        Ok(())
    }

    /// The watch list: every bridge whose OWN status says it was closed
    /// as never sent — automatically or by a person — with its absence row if
    /// any. Least recently checked first.
    pub fn absence_watch_list(&self) -> Result<Vec<(OperationRow, Option<AbsenceRow>)>> {
        let ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT o.id FROM operations o LEFT JOIN bridge_absence a ON a.op_id = o.id \
                     WHERE o.kind = 'bridge' AND o.status IN ('not_on_chain', 'not_executed_attested') \
                     AND o.tx_hash IS NOT NULL ORDER BY COALESCE(a.last_checked_unix, 0) ASC, o.id ASC",
                )
                .map_err(db("prepare watch list"))?;
            stmt.query_map([], |r| r.get(0))
                .map_err(db("query watch list"))?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(db("read watch list"))?
        };
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(op) = self.get_operation(&id)? {
                out.push((op, self.absence(&id)?));
            }
        }
        Ok(out)
    }

    /// The sweep saw this send on the network (in `block`, when an
    /// endpoint said). Kept for good: nothing can prove such a send absent.
    /// Any earlier absence pass is reset, so a
    /// pass taken before the sighting never counts towards a close.
    pub fn note_seen(&self, op_id: &str, block: Option<u64>, now: i64) -> Result<()> {
        self.record_absence(op_id, 0, now)?;
        self.conn
            .execute(
                "UPDATE bridge_absence SET seen_unix = ?2, seen_block = COALESCE(?3, seen_block), \
                 first_finalized = 0, first_unix = ?2 WHERE op_id = ?1",
                params![op_id, now, block.map(|b| b as i64)],
            )
            .map_err(db("note seen"))?;
        Ok(())
    }

    /// One watch-list re-check happened.
    pub fn note_watch_check(&self, op_id: &str, now: i64) -> Result<()> {
        self.record_absence(op_id, 0, now)?;
        self.conn
            .execute(
                "UPDATE bridge_absence SET last_checked_unix = ?2, checks = checks + 1 WHERE op_id = ?1",
                params![op_id, now],
            )
            .map_err(db("note watch check"))?;
        Ok(())
    }

    /// Close a bridge as never sent — the status change, its
    /// events, its history entry, the absence record and the budget
    /// settlement commit together or not at all. `false` when the row
    /// changed meanwhile (nothing written).
    pub fn close_bridge_absent(
        &self,
        old: &OperationRow,
        new: &OperationRow,
        events: &[EventRow],
        now: i64,
        release: bool,
    ) -> Result<bool> {
        self.atomically(|s| {
            if !s.replace_operation_if_unchanged(old, new)? {
                return Ok(false);
            }
            for event in events {
                s.insert_event(event)?;
            }
            s.record_attempt(&new.id, now, &new.status, Some("bridge_absence"), new.reason.as_deref())?;
            s.record_absence(&new.id, 0, now)?;
            // Without positive evidence the budget stays charged
            // (an open hold becomes a charge, so nothing can discard it).
            let settled = if release {
                s.release_spend_settled(&new.machine, &new.id, now)?
            } else {
                s.commit_policy_reservation(&new.machine, &new.id)?;
                SpendSettlement::Nothing
            };
            let settled = match settled {
                SpendSettlement::Released { .. } => StoredSettlement::Released,
                SpendSettlement::Discarded(hold) => StoredSettlement::Discarded { hold },
                SpendSettlement::Nothing => StoredSettlement::Nothing,
            };
            let json = serde_json::to_string(&settled)
                .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("encode settlement: {e}")))))?;
            s.conn
                .execute(
                    "UPDATE bridge_absence SET closed_unix = ?2, settlement_json = ?3, last_checked_unix = ?2 WHERE op_id = ?1",
                    params![new.id, now, json],
                )
                .map_err(db("close absence"))?;
            Ok(true)
        })
    }

    /// A bridge closed as never sent is on the network after
    /// all. The status change, events, history entry, the restored budget
    /// (the released charge counts again, or the discarded hold becomes a
    /// charge) and leaving the watch list commit together.
    pub fn reopen_bridge(
        &self,
        old: &OperationRow,
        new: &OperationRow,
        events: &[EventRow],
        now: i64,
    ) -> Result<bool> {
        self.atomically(|s| {
            if !s.replace_operation_if_unchanged(old, new)? {
                return Ok(false);
            }
            for event in events {
                s.insert_event(event)?;
            }
            s.record_attempt(
                &new.id,
                now,
                &new.status,
                Some("bridge_absence"),
                new.reason.as_deref(),
            )?;
            let settled = s
                .absence(&new.id)?
                .and_then(|a| a.settlement_json)
                .and_then(|j| serde_json::from_str::<StoredSettlement>(&j).ok());
            match settled {
                Some(StoredSettlement::Discarded { hold }) => s.record_spend(&hold)?,
                Some(StoredSettlement::Nothing) => {}
                // Released, or a close recorded before settlements were kept:
                // withdraw the latest release, if there is one.
                Some(StoredSettlement::Released) | None => {
                    s.revoke_release(&new.machine, &new.id)?;
                }
            }
            // Back on the network: off the watch list, and remembered as seen
            // so it can never be proven absent again.
            s.conn
                .execute(
                    "UPDATE bridge_absence SET closed_unix = NULL, settlement_json = NULL WHERE op_id = ?1",
                    params![new.id],
                )
                .map_err(db("reopen absence"))?;
            s.note_seen(&new.id, None, now)?;
            Ok(true)
        })
    }

    /// A send closed as never sent turned up on the network, so its
    /// release is undone and the spend counts again. Only the latest release
    /// is withdrawn.
    pub fn revoke_release(&self, machine: &str, ref_id: &str) -> Result<bool> {
        let n = self
            .conn
            .execute(
                "DELETE FROM policy_spend WHERE rowid = (SELECT MAX(rowid) FROM policy_spend WHERE machine = ?1 AND ref_id = ?2 AND kind = 'release')",
                params![machine, ref_id],
            )
            .map_err(db("revoke release"))?;
        Ok(n == 1)
    }
}
