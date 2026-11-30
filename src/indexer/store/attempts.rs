use super::*;

/// One attempt under an operation id, oldest first. The `operations`
/// row shows the worst unresolved state; these show how it got there.
#[derive(Debug, Clone, Serialize)]
pub struct AttemptRow {
    pub ts_unix: i64,
    pub status: String,
    pub reason_code: Option<String>,
    pub reason: Option<String>,
}

impl IndexerStore {
    /// Append one attempt. Never updates or replaces an earlier one.
    pub fn record_attempt(
        &self,
        op_id: &str,
        ts_unix: i64,
        status: &str,
        reason_code: Option<&str>,
        reason: Option<&str>,
    ) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO operation_attempts (op_id, ts_unix, status, reason_code, reason) VALUES (?1,?2,?3,?4,?5)",
                params![op_id, ts_unix, status, reason_code, reason],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("record attempt: {e}")))))?;
        Ok(())
    }

    /// Whether the 0.1.1 bookkeeping recorded any attempt under `op_id` (the
    /// upgrade leaves such an operation to it).
    pub fn has_attempts(&self, op_id: &str) -> Result<bool> {
        self.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM operation_attempts WHERE op_id = ?1)",
                params![op_id],
                |r| r.get(0),
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("read attempts: {e}"))
                ))
            })
    }

    /// The most recent `limit` attempts under `op_id` (oldest first), and how
    /// many there are in all: a list page, so a key retried many times never
    /// grows an answer without bound.
    pub fn recent_attempts(&self, op_id: &str, limit: usize) -> Result<(Vec<AttemptRow>, usize)> {
        let mut all = self.attempts(op_id)?;
        let total = all.len();
        if total > limit {
            all.drain(..total - limit);
        }
        Ok((all, total))
    }

    /// Every attempt under `op_id`, in the order they were written (rowid),
    /// whatever their timestamps say. For readers that reason about what
    /// happened before what, where a clock step must not reorder them.
    pub fn attempts_in_insertion_order(&self, op_id: &str) -> Result<Vec<AttemptRow>> {
        self.attempts_ordered(op_id, "rowid ASC")
    }

    /// Every attempt under `op_id`, oldest first.
    pub fn attempts(&self, op_id: &str) -> Result<Vec<AttemptRow>> {
        self.attempts_ordered(op_id, "ts_unix ASC, rowid ASC")
    }

    fn attempts_ordered(&self, op_id: &str, order: &'static str) -> Result<Vec<AttemptRow>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT ts_unix, status, reason_code, reason FROM operation_attempts WHERE op_id = ?1 ORDER BY {order}"
            ))
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare attempts: {e}")))))?;
        let rows = stmt
            .query_map(params![op_id], |r| {
                Ok(AttemptRow {
                    ts_unix: r.get(0)?,
                    status: r.get(1)?,
                    reason_code: r.get(2)?,
                    reason: r.get(3)?,
                })
            })
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query attempts: {e}"))
                ))
            })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("read attempts: {e}"))
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempts_are_appended_never_replaced() {
        let s = IndexerStore::open(Path::new(":memory:")).unwrap();
        s.record_attempt(
            "op",
            1,
            "send_unconfirmed",
            Some("send_response_lost"),
            Some("lost"),
        )
        .unwrap();
        s.record_attempt("op", 2, "policy_denied", Some("x"), None)
            .unwrap();
        let a = s.attempts("op").unwrap();
        assert_eq!(
            a.iter().map(|r| r.status.as_str()).collect::<Vec<_>>(),
            ["send_unconfirmed", "policy_denied"]
        );
        assert!(s.attempts("other").unwrap().is_empty());
    }

    #[test]
    fn insertion_order_ignores_timestamps() {
        let s = IndexerStore::open(Path::new(":memory:")).unwrap();
        s.record_attempt("op", 5, "executed_attested", None, None)
            .unwrap();
        s.record_attempt("op", 1, "never_broadcast", None, None)
            .unwrap();
        let order = |a: Vec<AttemptRow>| a.into_iter().map(|r| r.status).collect::<Vec<_>>();
        assert_eq!(
            order(s.attempts_in_insertion_order("op").unwrap()),
            ["executed_attested", "never_broadcast"]
        );
        assert_eq!(
            order(s.attempts("op").unwrap()),
            ["never_broadcast", "executed_attested"]
        );
    }

    #[test]
    fn recent_attempts_keep_the_newest_and_count_all() {
        let s = IndexerStore::open(Path::new(":memory:")).unwrap();
        for t in 0..5 {
            s.record_attempt("op", t, &format!("s{t}"), None, None)
                .unwrap();
        }
        let (recent, total) = s.recent_attempts("op", 2).unwrap();
        assert_eq!(total, 5);
        assert_eq!(
            recent.iter().map(|r| r.status.as_str()).collect::<Vec<_>>(),
            ["s3", "s4"]
        );
        assert_eq!(s.recent_attempts("op", 10).unwrap().0.len(), 5);
    }
}
