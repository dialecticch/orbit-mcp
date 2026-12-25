use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// This attempt created the hold; it may release it if it never sent.
    Created,
    /// A hold for the identical intent already existed; this attempt reuses it.
    Reused,
}

impl IndexerStore {
    /// A retry of identical intent (same machine, operation id, kind,
    /// amount and recipient) reuses its hold; anything else is refused. A hold from before Orbit
    /// noted the recipient has none; its retry reuses it and fills the recipient in.
    pub fn reserve_or_reuse_policy(&self, row: &SpendRow) -> Result<Hold> {
        let existing: Option<(String, String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT kind, notional_raw, recipient FROM policy_reservations WHERE machine=?1 AND ref_id=?2",
                params![row.machine, row.ref_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_error)?;
        match existing {
            None => self.reserve_policy(row).map(|_| Hold::Created),
            Some((kind, notional, recipient))
                if kind == row.kind
                    && notional == row.notional_raw
                    && (recipient.is_none() || recipient == row.recipient) =>
            {
                // Counted from this attempt, so the cap window sees it now.
                self.conn
                    .execute(
                        "UPDATE policy_reservations SET ts_unix=?3, recipient=?4 WHERE machine=?1 AND ref_id=?2",
                        params![row.machine, row.ref_id, row.ts_unix, row.recipient],
                    )
                    .map_err(db_error)?;
                Ok(Hold::Reused)
            }
            Some(_) => Err(Error::Config(
                "This operation ID already holds budget for a different action; nothing was sent. Use a new operation ID.".into(),
            )),
        }
    }

    /// Caller holds policy.lock from fresh evaluation through reservation.
    /// Duplicate unresolved reservations never authorize another broadcast.
    pub fn reserve_policy(&self, row: &SpendRow) -> Result<()> {
        self.conn.execute(
            "INSERT INTO policy_reservations (machine, ref_id, ts_unix, kind, notional_raw, recipient) VALUES (?1,?2,?3,?4,?5,?6)",
            params![row.machine,row.ref_id,row.ts_unix,row.kind,row.notional_raw,row.recipient],
        ).map_err(|e| Error::Config(format!("Could not reserve policy budget; nothing sent. Reconcile any existing attempt with this operation ID: {e}")))?;
        Ok(())
    }

    /// Atomically move a known send's charge into the existing spend ledger.
    /// A failed commit leaves the reservation counted, never invisible.
    /// Charges and releases are netted per operation, so a send made
    /// after an earlier charge was released is charged again; a second
    /// commit for the same send is not.
    pub fn commit_policy_reservation(&self, machine: &str, ref_id: &str) -> Result<()> {
        self.atomically(|s| {
            let tx = &s.conn;
            tx.execute(
                "INSERT INTO policy_spend (machine,ts_unix,kind,notional_raw,ref_id,recipient) \
                 SELECT machine,ts_unix,kind,notional_raw,ref_id,recipient FROM policy_reservations WHERE machine=?1 AND ref_id=?2 \
                 AND (SELECT COUNT(*) FROM policy_spend WHERE machine=?1 AND ref_id=?2 AND kind != 'release') <= (SELECT COUNT(*) FROM policy_spend WHERE machine=?1 AND ref_id=?2 AND kind = 'release')",
                params![machine,ref_id],
            ).map_err(db_error)?;
            tx.execute(
                "DELETE FROM policy_reservations WHERE machine=?1 AND ref_id=?2",
                params![machine, ref_id],
            )
            .map_err(db_error)?;
            Ok(())
        })
    }

    /// A send this attempt made is charged: its hold moves into the spend
    /// ledger, or, when the hold is gone (a shared hold reconcile released
    /// mid-attempt), the attempt's own spend row is written. Never twice.
    pub fn commit_attempt_spend(&self, row: &SpendRow) -> Result<()> {
        self.atomically(|s| {
            let tx = &s.conn;
            tx.execute(
                "INSERT INTO policy_spend (machine,ts_unix,kind,notional_raw,ref_id,recipient) \
                 SELECT machine,ts_unix,kind,notional_raw,ref_id,recipient FROM policy_reservations WHERE machine=?1 AND ref_id=?2 \
                 AND (SELECT COUNT(*) FROM policy_spend WHERE machine=?1 AND ref_id=?2 AND kind != 'release') <= (SELECT COUNT(*) FROM policy_spend WHERE machine=?1 AND ref_id=?2 AND kind = 'release')",
                params![row.machine, row.ref_id],
            )
            .map_err(db_error)?;
            tx.execute(
                "INSERT INTO policy_spend (machine,ts_unix,kind,notional_raw,ref_id,recipient) \
                 SELECT ?1,?3,?4,?5,?2,?6 WHERE (SELECT COUNT(*) FROM policy_spend WHERE machine=?1 AND ref_id=?2 AND kind != 'release') <= (SELECT COUNT(*) FROM policy_spend WHERE machine=?1 AND ref_id=?2 AND kind = 'release')",
                params![row.machine, row.ref_id, row.ts_unix, row.kind, row.notional_raw, row.recipient],
            )
            .map_err(db_error)?;
            tx.execute(
                "DELETE FROM policy_reservations WHERE machine=?1 AND ref_id=?2",
                params![row.machine, row.ref_id],
            )
            .map_err(db_error)?;
            Ok(())
        })
    }

    /// The latest charge of `ref_id`, released or not.
    pub fn last_charge(&self, machine: &str, ref_id: &str) -> Result<Option<SpendRow>> {
        self.conn
            .query_row(
                "SELECT ts_unix, kind, notional_raw, recipient FROM policy_spend WHERE machine=?1 AND ref_id=?2 AND kind != 'release' ORDER BY rowid DESC LIMIT 1",
                params![machine, ref_id],
                |r| {
                    Ok(SpendRow {
                        machine: machine.to_string(),
                        ts_unix: r.get(0)?,
                        kind: r.get(1)?,
                        notional_raw: r.get(2)?,
                        ref_id: ref_id.to_string(),
                        recipient: r.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(db_error)
    }

    /// Whether an amount counts for `ref_id` now: an open hold, or a charge not released.
    pub fn amount_counts(&self, machine: &str, ref_id: &str) -> Result<bool> {
        self.conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM policy_reservations WHERE machine=?1 AND ref_id=?2) \
                 OR (SELECT COUNT(*) FROM policy_spend WHERE machine=?1 AND ref_id=?2 AND kind != 'release') \
                 > (SELECT COUNT(*) FROM policy_spend WHERE machine=?1 AND ref_id=?2 AND kind = 'release')",
                params![machine, ref_id],
                |r| r.get(0),
            )
            .map_err(db_error)
    }

    /// Remove and return the open hold for `ref_id`, whole (a
    /// reopened send restores exactly what was discarded).
    pub fn take_policy_reservation(&self, machine: &str, ref_id: &str) -> Result<Option<SpendRow>> {
        self.conn
            .query_row(
                "DELETE FROM policy_reservations WHERE machine=?1 AND ref_id=?2 RETURNING ts_unix, kind, notional_raw, recipient",
                params![machine, ref_id],
                |r| {
                    Ok(SpendRow {
                        machine: machine.to_string(),
                        ts_unix: r.get(0)?,
                        kind: r.get(1)?,
                        notional_raw: r.get(2)?,
                        ref_id: ref_id.to_string(),
                        recipient: r.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(db_error)
    }

    /// Only proven non-broadcast or reverted outcomes may release this hold.
    pub fn discard_policy_reservation(
        &self,
        machine: &str,
        ref_id: &str,
    ) -> Result<Option<String>> {
        self.conn.query_row("DELETE FROM policy_reservations WHERE machine=?1 AND ref_id=?2 RETURNING notional_raw",params![machine,ref_id],|r|r.get(0))
            .optional().map_err(db_error)
    }

    /// Called ONLY after policy.lock is acquired. No other policy execution
    /// can be between reservation and its durable pre-send probe. Thus an
    /// orphan with neither probe nor execution died before it could send.
    pub fn clear_unstarted_policy_reservations(&self) -> Result<()> {
        self.conn.execute(
            "DELETE FROM policy_reservations WHERE \
             NOT EXISTS (SELECT 1 FROM operations WHERE operations.id=policy_reservations.ref_id) AND \
             NOT EXISTS (SELECT 1 FROM executions WHERE executions.idempotency_key=policy_reservations.ref_id)",[],
        ).map_err(db_error)?;
        Ok(())
    }
}

fn db_error(e: rusqlite::Error) -> Error {
    Error::Internal(eyre::eyre!(
        "{}",
        crate::redact::scrub(&format!("policy reservation: {e}"))
    ))
}
