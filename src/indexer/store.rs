use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

mod absence;
mod attempts;
mod core_points;
mod policy_reservations;
pub use absence::AbsenceRow;
pub use attempts::AttemptRow;
pub use core_points::CorePoint;
pub use policy_reservations::Hold;
#[cfg(test)]
mod policy_reservations_tests;
mod unsaved;
mod upgrade;
mod wallet_history;
pub(crate) use wallet_history::SENT_BY;

/// One known-position row (event-sourced).
#[derive(Debug, Clone, Serialize)]
pub struct PositionRow {
    pub machine: String,
    pub position_id: String, // u256 decimal string
    pub last_value: String,
    pub last_block: u64,
    /// Block time of the latest event, when the RPC reported it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen_unix: Option<i64>,
}

/// One portfolio snapshot written by the background poller (or a `fresh` read).
#[derive(Debug, Clone, Serialize)]
pub struct SnapshotRow {
    pub machine: String,
    pub block: u64,
    pub ts_unix: i64,
    pub nav: String,          // humanized decimal string in nav_currency
    pub nav_currency: String, // e.g. "USDC" or "USD"
    pub positions_json: String,
    pub balances_json: String,
    pub guardrails_json: String,
    pub warnings_json: String,
    /// Accounting-currency decimals. `None` on rows written before
    /// this column existed — a cache-served doc then cannot do exposure
    /// arithmetic and says `unverifiable` instead of assuming a scale.
    #[serde(default)]
    pub nav_decimals: Option<u8>,
}

/// Which on-chain selectors resolved for a machine's module — persisted so
/// interface-version drift is diagnosable from `health_check` output alone.
#[derive(Debug, Clone, Serialize)]
pub struct InterfaceRow {
    pub machine: String,
    pub chain: String,
    pub module: String,
    /// "operatingMode" | "lockdownMode" (fallback) | "none"
    pub mode_selector: String,
    pub cooldown_selector_available: bool,
    pub detected_unix: i64,
}

/// One execution-ledger row (a write Orbit itself performed).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionRow {
    pub idempotency_key: String,
    pub machine: String,
    /// "agent" | "human"
    pub initiator: String,
    pub sim_receipt_id: String,
    pub tx_hash: Option<String>,
    /// "success" | "reverted" | "dropped"
    pub status: String,
    pub gas_used: Option<u64>,
    pub block: Option<u64>,
    pub decoded_events_json: String,
    /// Serialized ExecutionResult — returned verbatim on duplicate submission.
    pub result_json: String,
    pub ts_unix: i64,
    /// Policy verdict + evaluated rules that authorized this execution.
    /// None on legacy rows.
    pub policy_json: Option<String>,
}

/// Reliability spine: a durable record of ONE attempted operation and its
/// terminal status. Unlike `ExecutionRow` (which only exists once a tx is
/// broadcast), it captures attempts that failed BEFORE any tx was sent
/// (`sim_failed`, `rpc_unavailable`, `precondition_missing`). It is also the
/// generic pending-op store the reconcile pass specializes: `kind` selects a
/// resolver; `pending` rows are re-checked against chain state on startup.
#[derive(Debug, Clone, Serialize)]
pub struct OperationRow {
    pub id: String,
    pub machine: String,
    /// Selects the reconcile resolver: "execute" | "swap" | "bridge".
    pub kind: String,
    /// executed | reverted | sim_failed | rpc_unavailable | precondition_missing | pending
    pub status: String,
    /// Decoded taxonomy code or error kind (e.g. "max_value_loss_exceeded").
    pub reason_code: Option<String>,
    pub reason: Option<String>,
    pub remediation: Option<String>,
    /// Set once a tx is broadcast — the handle the reconcile pass checks.
    pub tx_hash: Option<String>,
    /// Call summary + any resolver-specific state.
    pub detail_json: String,
    pub created_unix: i64,
    pub updated_unix: i64,
}

fn operation_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OperationRow> {
    Ok(OperationRow {
        id: row.get(0)?,
        machine: row.get(1)?,
        kind: row.get(2)?,
        status: row.get(3)?,
        reason_code: row.get(4)?,
        reason: row.get(5)?,
        remediation: row.get(6)?,
        tx_hash: row.get(7)?,
        detail_json: row.get(8)?,
        created_unix: row.get(9)?,
        updated_unix: row.get(10)?,
    })
}

/// One on-chain event observed on the module (synced or self-initiated).
#[derive(Debug, Clone, Serialize)]
pub struct EventRow {
    pub machine: String,
    pub block: u64,
    pub tx_hash: String,
    pub log_index: u64,
    pub kind: String,
    /// "agent" | "human" (from the executions ledger) | "external"
    pub initiator: String,
    pub payload_json: String,
    pub ts_unix: Option<i64>,
}

/// One policy-relevant deployment (increase/swap) for the rolling-24h counter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct SpendRow {
    pub machine: String,
    pub ts_unix: i64,
    /// "increase" | "swap"
    pub kind: String,
    /// Accounting-ccy raw units, decimal string.
    pub notional_raw: String,
    pub ref_id: String,
    /// The recipient (checksum address) when this charge is an OWNER-COMPOSED
    /// egress leaf — the key of the per-target rolling-24h cap. `None` for
    /// every other deployment. A release row mirrors its charge's recipient
    /// so the per-recipient window nets the same way the machine window does.
    pub recipient: Option<String>,
}

/// How a closing operation's budget was settled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpendSettlement {
    /// A charge was released (a `release` row was written).
    Released { notional: String },
    /// An open hold was discarded; the row is what it held.
    Discarded(SpendRow),
    /// Nothing was held or charged.
    Nothing,
}

/// A write awaiting human confirmation on the owner endpoint.
#[derive(Debug, Clone, Serialize)]
pub struct PendingConfirmation {
    pub id: String,
    pub machine: String,
    pub call_spec_json: String,
    pub summary_json: String,
    pub sim_json: String,
    pub reason: String,
    pub initiator: String,
    pub created_unix: i64,
    pub expires_unix: i64,
    pub status: String,
    pub result_json: Option<String>,
    /// "veto_window" | "explicit_approval" (legacy rows: explicit_approval).
    pub mode: String,
    /// veto_window only: auto-executes at this time absent an objection.
    pub resolve_after: Option<i64>,
    /// Requested execution target: "dev" | "mainnet".
    pub target: String,
}

/// What the ledger says about a review whose action was sent, or may have been.
#[derive(Debug, Clone)]
pub(crate) struct SentReview {
    /// The review status it earns, and its lifecycle event.
    pub status: &'static str,
    pub kind: &'static str,
    pub tx_hash: Option<String>,
    /// The stored `ExecutionResult`, or what the operations row alone knows.
    pub result_json: String,
}

/// One executed action's realized-loss outcome (circuit breaker).
#[derive(Debug, Clone)]
pub struct BleedObsRow {
    pub machine: String,
    pub ts_unix: i64,
    pub ref_id: String,
    pub kind: String,
    pub realized_loss_raw: String,
    pub max_allowed_loss_raw: String,
    pub detail_json: String,
}

/// A circuit-breaker trip (history row; uncleared = in force).
#[derive(Debug, Clone)]
pub struct BreakerTripRow {
    pub id: i64,
    pub machine: String,
    pub tripped_unix: i64,
    pub reason: String,
    pub evidence_json: String,
    pub escalated: bool,
    pub cleared_unix: Option<i64>,
    pub cleared_by: Option<String>,
}

/// An activation intent the journal holds and no retry has resolved yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedActivation {
    /// `activating` or `activation_conflict`.
    pub status: String,
    /// The target's bytes when the intent began (`None`: no file).
    pub before: Option<String>,
    /// The stamped bytes the activation writes.
    pub after: String,
    /// The file the activation writes.
    pub target: String,
}

/// A mandate change awaiting owner approval.
#[derive(Debug, Clone, Serialize)]
pub struct MandateProposal {
    pub id: String,
    pub machine: String,
    pub mandate_toml: String,
    pub diff_json: String,
    pub created_unix: i64,
    pub expires_unix: i64,
    pub status: String,
}

/// What to read out of the operations ledger.
///
/// Newest first, always bounded: the ledger grows without limit, so a caller
/// that forgets a bound is the bug, not the row count.
#[derive(Debug, Default, Clone, Copy)]
pub struct OperationQuery<'a> {
    /// One machine, or every machine.
    pub machine: Option<&'a str>,
    /// One exact status, or every status.
    pub status: Option<&'a str>,
    /// Only rows updated at or after this unix second.
    pub since: i64,
    /// Keyset cursor: `(updated_unix, id)` of the last row already returned.
    pub before: Option<(i64, &'a str)>,
    pub limit: u32,
    /// Exclude rows that reached a closed status -- what
    /// `list_incomplete_operations` means by "incomplete". The list is
    /// [`crate::reliability::CLOSED_STATUSES_SQL`], the single copy.
    pub incomplete_only: bool,
}

/// The event kinds the chain indexer (`event_sync`) writes from the module's
/// own logs, "unknown" for a log it does not recognise. A reset forgets these
/// rows: the rebuild reads them again from the chain, so an event a
/// reorg dropped does not linger. Every other row in `events` is Orbit's own
/// record (reviews, breaker and mandate history, ledger rows) and stays.
pub const SYNCED_EVENT_KINDS: &[&str] = &[
    "PositionManaged",
    "Swap",
    "AllowedInstrRootChanged",
    "Paused",
    "Unpaused",
    "Suspended",
    "Unsuspended",
    "OperatorAdded",
    "OperatorRemoved",
    "GuardianAdded",
    "GuardianRemoved",
    "SwapperTargetsSet",
    "FeedRouteRegistered",
    "FeedRouteCleared",
    "unknown",
];

/// How long a review that ended as failed or dropped is still corrected
/// ([`IndexerStore::settle_open_reviews`]).
const LATE_REVIEW_S: i64 = 30 * 86_400;

pub struct IndexerStore {
    conn: Connection,
    /// The wallets this process's settings name; `None` until it says so.
    named: std::cell::RefCell<Option<std::sync::Arc<wallet_history::Named>>>,
    /// Results of sends that could not be written yet, by key ([`unsaved`]).
    unsaved: std::cell::RefCell<std::collections::BTreeMap<String, ExecutionRow>>,
}

fn execution_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ExecutionRow> {
    Ok(ExecutionRow {
        idempotency_key: row.get(0)?,
        machine: row.get(1)?,
        initiator: row.get(2)?,
        sim_receipt_id: row.get(3)?,
        tx_hash: row.get(4)?,
        status: row.get(5)?,
        gas_used: row.get::<_, Option<i64>>(6)?.map(|g| g as u64),
        block: row.get::<_, Option<i64>>(7)?.map(|b| b as u64),
        decoded_events_json: row.get(8)?,
        result_json: row.get(9)?,
        ts_unix: row.get(10)?,
        policy_json: row.get(11)?,
    })
}

/// How many readings one thinning step removes before the store lock is
/// released: an implementation constant that keeps each transaction short (a
/// send or the reference-connection check never waits long behind it); it
/// changes nothing about what is kept.
pub const THIN_BATCH_ROWS: usize = 500;

/// Where a linear thinning pass is: the last reading read, and the
/// day bucket still open (its id so far kept, earlier ones held back).
#[derive(Debug, Default, Clone)]
pub struct ThinCursor {
    after: Option<(i64, i64)>,
    open: Option<(i64, i64)>,
    held: Vec<i64>,
    /// The pass is complete.
    pub done: bool,
}

impl IndexerStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
            // The position ledger lives beside the credentials; the parent
            // (usually the state dir) must not be world-traversable.
            let _ = crate::perms::harden_dir(parent);
        }
        let conn = Connection::open(path).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("sqlite open {}: {}", path.display(), e))
            ))
        })?;
        // `Connection::open` creates at umask (0644). Tighten the db and its
        // WAL sidecars (created by the pragma below on first write; chmod'd
        // next open if they outlive us).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in [
                path.to_path_buf(),
                // sqlite sidecar naming: "<db-path>-wal" / "<db-path>-shm"
                std::path::PathBuf::from(format!("{}-wal", path.display())),
                std::path::PathBuf::from(format!("{}-shm", path.display())),
            ] {
                if f.exists() {
                    let _ = std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600));
                }
            }
        }
        // WAL + busy_timeout: this file is opened by the server, one-shot CLI
        // calls and the owner endpoint, so a concurrent writer must wait
        // rather than fail with an instant SQLITE_BUSY (including on the
        // recovery-critical pending row), and WAL keeps readers from blocking
        // writers. 5s comfortably covers any transaction this store runs.
        // (journal_mode returns a row, so `pragma_update` for both.)
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("journal_mode=WAL: {}", e))
                ))
            })?;
        conn.pragma_update(None, "busy_timeout", 5_000)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("busy_timeout: {}", e))
                ))
            })?;
        conn.execute_batch(SCHEMA).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("schema init: {}", e))
            ))
        })?;
        // In-place migrations for older databases. ALTER errors with
        // "duplicate column name" when the column exists — benign. Any OTHER
        // error (disk full, locked, corrupt) fails the open loudly.
        for (sql, what) in [
            (
                "ALTER TABLE pending_confirmations ADD COLUMN mode TEXT NOT NULL DEFAULT 'explicit_approval'",
                "pending_confirmations.mode",
            ),
            (
                "ALTER TABLE pending_confirmations ADD COLUMN resolve_after INTEGER",
                "pending_confirmations.resolve_after",
            ),
            // Reviews persist the REQUESTED execution target so an
            // owner-approved mainnet action executes on mainnet (legacy rows
            // default to 'dev').
            (
                "ALTER TABLE pending_confirmations ADD COLUMN target TEXT NOT NULL DEFAULT 'dev'",
                "pending_confirmations.target",
            ),
            // When a review was claimed for execution (NULL on a row claimed by an
            // older version): what a stranded claim's age is judged by.
            (
                "ALTER TABLE pending_confirmations ADD COLUMN claimed_unix INTEGER",
                "pending_confirmations.claimed_unix",
            ),
            // The key the agent sent the action under, and the digest of what it asked for: a
            // repeat finds the review that is already there (NULL on older rows).
            (
                "ALTER TABLE pending_confirmations ADD COLUMN agent_key TEXT",
                "pending_confirmations.agent_key",
            ),
            (
                "ALTER TABLE pending_confirmations ADD COLUMN agent_digest TEXT",
                "pending_confirmations.agent_digest",
            ),
            // The policy verdict + evaluated rules that authorized an
            // execution live on the ledger row.
            (
                "ALTER TABLE executions ADD COLUMN policy_json TEXT",
                "executions.policy_json",
            ),
            // The accounting currency's decimals. NULL on rows from older
            // releases — exposure netting then reports `unverifiable` rather
            // than assuming 18.
            (
                "ALTER TABLE snapshots ADD COLUMN nav_decimals INTEGER",
                "snapshots.nav_decimals",
            ),
            // The recipient of an owner-composed egress charge: the key the
            // per-target rolling-24h cap nets on. NULL on every other row.
            (
                "ALTER TABLE policy_spend ADD COLUMN recipient TEXT",
                "policy_spend.recipient",
            ),
            // bridge_absence's later columns. The CREATE TABLE has them all;
            // these stay, idempotent, for older state dirs.
            (
                "ALTER TABLE bridge_absence ADD COLUMN settlement_json TEXT",
                "bridge_absence.settlement_json",
            ),
            (
                "ALTER TABLE bridge_absence ADD COLUMN last_checked_unix INTEGER",
                "bridge_absence.last_checked_unix",
            ),
            (
                "ALTER TABLE bridge_absence ADD COLUMN checks INTEGER NOT NULL DEFAULT 0",
                "bridge_absence.checks",
            ),
            (
                "ALTER TABLE bridge_absence ADD COLUMN seen_unix INTEGER",
                "bridge_absence.seen_unix",
            ),
            (
                "ALTER TABLE bridge_absence ADD COLUMN seen_block INTEGER",
                "bridge_absence.seen_block",
            ),
            // NULL on readings of releases that counted a unified account's money another way.
            (
                "ALTER TABLE core_points ADD COLUMN spot_is_all INTEGER",
                "core_points.spot_is_all",
            ),
        ] {
            if let Err(e) = conn.execute(sql, []) {
                let msg = e.to_string();
                if !msg.contains("duplicate column name") {
                    return Err(Error::Internal(eyre::eyre!(
                        "{}",
                        crate::redact::scrub(&format!("migration {what}: {e}"))
                    )));
                }
            }
        }
        let store = Self {
            conn,
            named: Default::default(),
            unsaved: Default::default(),
        };
        // One-time, idempotent cleanup of rows older versions wrote with
        // status words the reliability taxonomy does not know.
        store.upgrade_hyperliquid_account_statuses()?;
        if let Err(e) = store.restore_unsaved() {
            tracing::warn!(error = %e, "results left unsaved by an earlier run could not be looked up");
        }
        Ok(store)
    }

    /// Forget the index so it is rebuilt from the chain on the next read.
    /// Optional `machine` limits it to one machine's rows. Clears positions,
    /// snapshots and the checkpoint, and the events the chain indexer read
    /// ([`SYNCED_EVENT_KINDS`]): the rebuild reads them again from the deploy
    /// block, so an event a reorg dropped is gone. Orbit's own records
    /// and the loss check's observations and holds are never touched. One
    /// unit: everything goes or nothing does.
    pub fn reset(&self, machine: Option<&str>) -> Result<()> {
        if let Some(name) = machine {
            self.own_history(name)?;
        }
        let kinds = SYNCED_EVENT_KINDS
            .iter()
            .map(|k| format!("'{k}'"))
            .collect::<Vec<_>>()
            .join(", ");
        // block > 0: a synced event always carries its chain block; Orbit's
        // own rows use 0, or u64::MAX (stored as -1) for "not mined".
        let synced = format!("kind IN ({kinds}) AND block > 0");
        let filter = if machine.is_some() {
            " AND machine = ?1"
        } else {
            ""
        };
        let statements = [
            (
                "positions",
                format!("DELETE FROM positions WHERE 1=1{filter}"),
            ),
            (
                "checkpoints",
                format!("DELETE FROM checkpoints WHERE 1=1{filter}"),
            ),
            (
                "snapshots",
                format!("DELETE FROM snapshots WHERE 1=1{filter}"),
            ),
            (
                "events",
                format!("DELETE FROM events WHERE {synced}{filter}"),
            ),
        ];
        self.atomically(|store| {
            for (what, sql) in &statements {
                let done = match machine {
                    Some(name) => store.conn.execute(sql, params![name]),
                    None => store.conn.execute(sql, []),
                };
                done.map_err(|e| {
                    Error::Internal(eyre::eyre!(
                        "{}",
                        crate::redact::scrub(&format!("reset {what}: {e}"))
                    ))
                })?;
            }
            Ok(())
        })
    }

    /// Known positions, derived from the latest VALUED `PositionManaged`
    /// event per position. Nothing writes a separate positions table:
    /// the indexer stores `PositionManaged` only as events, so the events are
    /// the single source of truth. A position whose latest recorded value is
    /// zero (fully exited) is left out; a position with no recorded event is
    /// absent, not zero.
    pub fn list_positions(&self, machine: &str) -> Result<Vec<PositionRow>> {
        self.own_history(machine)?;
        let mut latest: std::collections::BTreeMap<String, PositionRow> =
            std::collections::BTreeMap::new();
        // Ascending (block, log_index): a later row replaces an earlier one.
        for (row, position_id, value) in self.valued_position_events(machine)? {
            latest.insert(
                position_id.clone(),
                PositionRow {
                    machine: row.machine,
                    position_id,
                    last_value: value,
                    last_block: row.block,
                    last_seen_unix: row.ts_unix,
                },
            );
        }
        let mut out: Vec<PositionRow> = latest
            .into_values()
            .filter(|p| {
                p.last_value
                    .parse::<alloy::primitives::U256>()
                    .is_ok_and(|v| !v.is_zero())
            })
            .collect();
        out.sort_by_key(|p| std::cmp::Reverse(p.last_block));
        Ok(out)
    }

    /// Chain-observed, valued `PositionManaged` events for a machine in chain
    /// order, with the position id and value read from the payload. Rows with
    /// an unreadable payload are skipped: a value we cannot read is not a
    /// value of zero.
    fn valued_position_events(&self, machine: &str) -> Result<Vec<(EventRow, String, String)>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT machine, block, tx_hash, log_index, kind, initiator, payload_json, ts_unix \
                 FROM events WHERE machine = ?1 AND kind = 'PositionManaged' AND block > 0 \
                 ORDER BY block ASC, log_index ASC",
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("prepare positions: {}", e))
                ))
            })?;
        let rows = stmt
            .query_map(params![machine], event_from_row)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query positions: {}", e))
                ))
            })?;
        let mut out = Vec::new();
        for r in rows {
            let row = r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("row: {}", e))
                ))
            })?;
            let Ok(payload) = serde_json::from_str::<serde_json::Value>(&row.payload_json) else {
                continue;
            };
            if payload["with_valuation"] != serde_json::Value::Bool(true) {
                continue;
            }
            let (Some(pid), Some(value)) = (
                payload["position_id"].as_str().map(str::to_string),
                payload["value"].as_str().map(str::to_string),
            ) else {
                continue;
            };
            if value.parse::<alloy::primitives::U256>().is_err() {
                continue;
            }
            out.push((row, pid, value));
        }
        Ok(out)
    }

    /// Thin `machine`'s readings older than `before_unix` to the last
    /// one of each `bucket_s` bucket, the rule the history tool samples with
    /// (`bucket_last`): latest time, then latest row, per bucket. Newer
    /// readings are untouched. Returns how many were removed. Runs batch by
    /// batch ([`Self::thin_snapshots_batch`]) until nothing is left to thin.
    pub fn thin_snapshots(&self, machine: &str, before_unix: i64, bucket_s: i64) -> Result<usize> {
        let mut cursor = ThinCursor::default();
        let mut total = 0;
        loop {
            total += self.thin_snapshots_step(
                machine,
                before_unix,
                bucket_s,
                THIN_BATCH_ROWS,
                &mut cursor,
            )?;
            if cursor.done {
                return Ok(total);
            }
        }
    }

    /// One bounded, linear step of [`Self::thin_snapshots`]. Reads the
    /// next `limit` old readings in (time, id) order after `cursor`, keeps
    /// the last reading of each day bucket and deletes the others by id, in
    /// one short transaction, so a caller can release the store lock between
    /// steps. A bucket that may continue into the next step is held back in
    /// the cursor. Every reading is visited once over the whole pass.
    pub fn thin_snapshots_step(
        &self,
        machine: &str,
        before_unix: i64,
        bucket_s: i64,
        limit: usize,
        cursor: &mut ThinCursor,
    ) -> Result<usize> {
        let fail = |e: rusqlite::Error| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("thin_snapshots: {}", e))
            ))
        };
        if bucket_s <= 0 || limit == 0 || cursor.done {
            cursor.done = true;
            return Ok(0);
        }
        let (after_ts, after_id) = cursor.after.unwrap_or((i64::MIN, i64::MIN));
        let rows: Vec<(i64, i64)> = {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT ts_unix, id FROM snapshots \
                     WHERE machine = ?1 AND ts_unix < ?2 \
                       AND (ts_unix > ?3 OR (ts_unix = ?3 AND id > ?4)) \
                     ORDER BY ts_unix, id LIMIT ?5",
                )
                .map_err(fail)?;
            stmt.query_map(
                params![machine, before_unix, after_ts, after_id, limit as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(fail)?
            .collect::<rusqlite::Result<_>>()
            .map_err(fail)?
        };
        let finished = rows.len() < limit;
        let mut victims: Vec<i64> = Vec::new();
        let bucket = |ts: i64| ts.div_euclid(bucket_s);
        for (ts, id) in &rows {
            if let Some((open, last)) = cursor.open
                && open != bucket(*ts)
            {
                // The open bucket is complete: its last reading stays.
                victims.extend(cursor.held.drain(..).filter(|v| *v != last));
                cursor.open = None;
            }
            if let Some((_, last)) = cursor.open.as_mut() {
                cursor.held.push(*last);
                *last = *id;
            } else {
                cursor.open = Some((bucket(*ts), *id));
            }
        }
        if let Some((ts, id)) = rows.last() {
            cursor.after = Some((*ts, *id));
        }
        if finished {
            // The last bucket in range is complete too: its last stays.
            victims.append(&mut cursor.held);
            cursor.open = None;
            cursor.done = true;
        }
        if victims.is_empty() {
            return Ok(0);
        }
        self.conn.execute_batch("BEGIN IMMEDIATE").map_err(fail)?;
        let deleted = (|| {
            let mut stmt = self
                .conn
                .prepare_cached("DELETE FROM snapshots WHERE id = ?1")
                .map_err(fail)?;
            let mut n = 0;
            for id in &victims {
                n += stmt.execute(params![id]).map_err(fail)?;
            }
            Ok::<usize, Error>(n)
        })();
        match deleted {
            Ok(n) => {
                self.conn.execute_batch("COMMIT").map_err(fail)?;
                Ok(n)
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// The file's size and its unused (free-list) space, in bytes.
    pub fn file_space(&self) -> Result<(u64, u64)> {
        crate::indexer::integrity::file_space(&self.conn).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("file_space: {}", e))
            ))
        })
    }

    /// The time of `machine`'s oldest kept reading.
    pub fn oldest_snapshot_ts(&self, machine: &str) -> Result<Option<i64>> {
        self.own_history(machine)?;
        self.conn
            .query_row(
                "SELECT MIN(ts_unix) FROM snapshots WHERE machine = ?1",
                params![machine],
                |r| r.get(0),
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("oldest_snapshot_ts: {}", e))
                ))
            })
    }

    /// The block of `machine`'s last kept reading at or before
    /// `ts_unix`, so a window that starts inside thinned history still
    /// reaches back to the day's start.
    pub fn snapshot_block_at_or_before(&self, machine: &str, ts_unix: i64) -> Result<Option<u64>> {
        self.own_history(machine)?;
        self.conn
            .query_row(
                "SELECT block FROM snapshots WHERE machine = ?1 AND ts_unix <= ?2 \
                 ORDER BY ts_unix DESC, id DESC LIMIT 1",
                params![machine, ts_unix],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map(|b| b.map(|b| b.max(0) as u64))
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("snapshot_block_at_or_before: {}", e))
                ))
            })
    }

    /// SQLite's `quick_check` of this database, with the tables its
    /// problems name. Empty problems means it is sound.
    pub fn quick_check(&self) -> Result<crate::indexer::integrity::Report> {
        crate::indexer::integrity::check(&self.conn).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("quick_check: {}", e))
            ))
        })
    }

    pub fn insert_snapshot(&self, row: &SnapshotRow) -> Result<()> {
        self.own_history(&row.machine)?;
        self.conn
            .execute(
                "INSERT INTO snapshots (machine, block, ts_unix, nav, nav_currency, positions_json, balances_json, guardrails_json, warnings_json, nav_decimals) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    row.machine,
                    row.block as i64,
                    row.ts_unix,
                    row.nav,
                    row.nav_currency,
                    row.positions_json,
                    row.balances_json,
                    row.guardrails_json,
                    row.warnings_json,
                    row.nav_decimals.map(|d| d as i64)
                ],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("insert snapshot: {}", e)))))?;
        Ok(())
    }

    /// Every machine with a saved reading, also one no longer configured.
    pub fn snapshot_machines(&self) -> Result<Vec<String>> {
        let failed = |e: rusqlite::Error| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("snapshot_machines: {}", e))
            ))
        };
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT machine FROM snapshots")
            .map_err(failed)?;
        stmt.query_map([], |r| r.get(0))
            .map_err(failed)?
            .collect::<std::result::Result<_, _>>()
            .map_err(failed)
    }

    pub fn latest_snapshot(&self, machine: &str) -> Result<Option<SnapshotRow>> {
        self.own_history(machine)?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT machine, block, ts_unix, nav, nav_currency, positions_json, balances_json, guardrails_json, warnings_json, nav_decimals \
                 FROM snapshots WHERE machine = ?1 ORDER BY ts_unix DESC, id DESC LIMIT 1",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare latest: {}", e)))))?;
        stmt.query_row(params![machine], snapshot_from_row)
            .optional()
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query latest: {}", e))
                ))
            })
    }

    pub fn snapshots_between(
        &self,
        machine: &str,
        from_unix: i64,
        to_unix: i64,
    ) -> Result<Vec<SnapshotRow>> {
        self.own_history(machine)?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT machine, block, ts_unix, nav, nav_currency, positions_json, balances_json, guardrails_json, warnings_json, nav_decimals \
                 FROM snapshots WHERE machine = ?1 AND ts_unix >= ?2 AND ts_unix <= ?3 ORDER BY ts_unix ASC, id ASC",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare range: {}", e)))))?;
        let rows = stmt
            .query_map(params![machine, from_unix, to_unix], snapshot_from_row)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query range: {}", e))
                ))
            })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("row: {}", e))
                ))
            })?);
        }
        Ok(out)
    }

    pub fn insert_execution(&self, row: &ExecutionRow) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO executions (idempotency_key, machine, initiator, sim_receipt_id, tx_hash, status, gas_used, block, decoded_events_json, result_json, ts_unix, policy_json) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    row.idempotency_key,
                    row.machine,
                    row.initiator,
                    row.sim_receipt_id,
                    row.tx_hash,
                    row.status,
                    row.gas_used.map(|g| g as i64),
                    row.block.map(|b| b as i64),
                    row.decoded_events_json,
                    row.result_json,
                    row.ts_unix,
                    row.policy_json
                ],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("insert execution: {}", e)))))?;
        Ok(())
    }

    /// The stored answer of an action whose outcome was corrected: one that never settled gets what
    /// the network shows. A settled answer is never touched.
    pub fn correct_unsettled_execution(
        &self,
        idempotency_key: &str,
        status: &str,
        tx_hash: &str,
    ) -> Result<()> {
        if self.unsaved_unsettled(idempotency_key) {
            self.change_unsaved(idempotency_key, |r| {
                r.status = status.into();
                r.tx_hash = Some(tx_hash.into());
            });
            return Ok(());
        }
        self.conn
            .execute(
                "UPDATE executions SET status = ?2, tx_hash = ?3 WHERE idempotency_key = ?1 \
                 AND status IN ('pending', 'unknown_broadcast', 'dropped', 'lost')",
                params![idempotency_key, status, tx_hash],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("correct unsettled execution: {}", e))
                ))
            })?;
        Ok(())
    }

    /// Removes the stored answer of an action that turned out not to have happened, so its key can
    /// be used again. A settled answer is never touched.
    pub fn drop_unsettled_execution(&self, idempotency_key: &str) -> Result<()> {
        if self.unsaved_unsettled(idempotency_key) {
            self.forget_unsaved(idempotency_key)?;
        }
        self.conn
            .execute(
                "DELETE FROM executions WHERE idempotency_key = ?1 \
                 AND status IN ('pending', 'unknown_broadcast', 'dropped', 'lost')",
                params![idempotency_key],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("drop unsettled execution: {}", e))
                ))
            })?;
        Ok(())
    }

    pub fn get_execution(&self, idempotency_key: &str) -> Result<Option<ExecutionRow>> {
        if let Some(row) = self.unsaved_execution(idempotency_key) {
            return Ok(Some(row));
        }
        let mut stmt = self
            .conn
            .prepare(
                "SELECT idempotency_key, machine, initiator, sim_receipt_id, tx_hash, status, gas_used, block, decoded_events_json, result_json, ts_unix, policy_json \
                 FROM executions WHERE idempotency_key = ?1",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare exec: {}", e)))))?;
        stmt.query_row(params![idempotency_key], execution_from_row)
            .optional()
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query exec: {}", e))
                ))
            })
    }

    pub fn get_execution_by_tx(&self, tx_hash: &str) -> Result<Option<ExecutionRow>> {
        let unsaved = self.unsaved_where(|r| r.tx_hash.as_deref() == Some(tx_hash));
        if let Some(row) = unsaved.into_iter().next() {
            return Ok(Some(row));
        }
        let mut stmt = self
            .conn
            .prepare(
                "SELECT idempotency_key, machine, initiator, sim_receipt_id, tx_hash, status, gas_used, block, decoded_events_json, result_json, ts_unix, policy_json \
                 FROM executions WHERE tx_hash = ?1 LIMIT 1",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare exec-by-tx: {}", e)))))?;
        stmt.query_row(params![tx_hash], execution_from_row)
            .optional()
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query exec-by-tx: {}", e))
                ))
            })
    }

    /// Upsert an operation record (reliability spine). Keyed by id, so
    /// re-recording the same operation (e.g. a reconcile resolving a pending
    /// op) overwrites in place. `created_unix` is preserved on update.
    pub fn record_operation(&self, row: &OperationRow) -> Result<()> {
        let previous: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT status, detail_json FROM operations WHERE id = ?1",
                params![row.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("read operation detail: {}", e))
                ))
            })?;
        let previous = previous.as_ref().map(|(s, d)| (s.as_str(), d.as_str()));
        let detail = keep_slot_marker(previous.map(|p| p.1), &row.status, &row.detail_json);
        let detail = crate::reliability::first_send::keep(previous, &row.kind, &row.status, detail);
        let detail = wallet_history::keep_sender(previous.map(|p| p.1), &row.kind, detail);
        let row = &OperationRow {
            detail_json: detail,
            ..row.clone()
        };
        self.conn
            .execute(
                "INSERT INTO operations (id, machine, kind, status, reason_code, reason, remediation, tx_hash, detail_json, created_unix, updated_unix) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
                 ON CONFLICT(id) DO UPDATE SET status=excluded.status, reason_code=excluded.reason_code, \
                   reason=excluded.reason, remediation=excluded.remediation, tx_hash=excluded.tx_hash, \
                   detail_json=excluded.detail_json, updated_unix=excluded.updated_unix",
                params![
                    row.id, row.machine, row.kind, row.status, row.reason_code, row.reason,
                    row.remediation, row.tx_hash, row.detail_json, row.created_unix, row.updated_unix
                ],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("record operation: {}", e)))))?;
        self.copy_unsaved(&row.id);
        Ok(())
    }

    /// Apply one bridge observation only if its entire source row is still current.
    /// Status, scan progress and transition events commit together across processes.
    pub fn record_bridge_resolution_if_unchanged(
        &self,
        old: &OperationRow,
        new: &OperationRow,
        events: &[EventRow],
    ) -> Result<bool> {
        if old.kind != "bridge" || new.kind != "bridge" {
            return Err(Error::Internal(eyre::eyre!(
                "bridge resolution identity changed"
            )));
        }
        self.atomically(|s| {
            if !s.replace_operation_if_unchanged(old, new)? {
                return Ok(false);
            }
            for event in events {
                s.insert_event(event)?;
            }
            Ok(true)
        })
    }

    /// Compare-and-set: write `new` only if the stored row is still exactly
    /// `old` (every column). The caller wraps it in [`Self::atomically`] when
    /// side effects must commit with it. Keeps the saved send slot.
    pub fn replace_operation_if_unchanged(
        &self,
        old: &OperationRow,
        new: &OperationRow,
    ) -> Result<bool> {
        if old.id != new.id || old.machine != new.machine || old.kind != new.kind {
            return Err(Error::Internal(eyre::eyre!("operation identity changed")));
        }
        let detail = keep_slot_marker(Some(&old.detail_json), &new.status, &new.detail_json);
        let detail = crate::reliability::first_send::keep(
            Some((&old.status, &old.detail_json)),
            &new.kind,
            &new.status,
            detail,
        );
        let detail = wallet_history::keep_sender(Some(&old.detail_json), &new.kind, detail);
        let changed = self.conn.execute(
            "UPDATE operations SET status=?1, reason_code=?2, reason=?3, remediation=?4, tx_hash=?5, detail_json=?6, updated_unix=?7 WHERE id=?8 AND machine=?9 AND kind=?10 AND status=?11 AND reason_code IS ?12 AND reason IS ?13 AND remediation IS ?14 AND tx_hash IS ?15 AND detail_json=?16 AND created_unix=?17 AND updated_unix=?18",
            params![new.status,new.reason_code,new.reason,new.remediation,new.tx_hash,detail,new.updated_unix,old.id,old.machine,old.kind,old.status,old.reason_code,old.reason,old.remediation,old.tx_hash,old.detail_json,old.created_unix,old.updated_unix]
        ).map_err(|e| Error::Internal(e.into()))?;
        if changed == 1 {
            self.copy_unsaved(&new.id);
        }
        Ok(changed == 1)
    }

    /// Run `f` as one atomic unit: everything it writes commits together or
    /// not at all. At the top level it is an IMMEDIATE transaction, so the
    /// write lock is taken up front and what `f` reads is still true when it
    /// writes (no other connection writes between: the upgrade's
    /// compare-and-set relies on this). Inside another unit or transaction it
    /// is a SAVEPOINT, so a store method that is atomic on its own stays
    /// atomic inside a larger one.
    pub fn atomically<T>(&self, f: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        struct Unit<'a> {
            conn: &'a Connection,
            rollback: String,
            done: bool,
        }
        impl Drop for Unit<'_> {
            fn drop(&mut self) {
                if !self.done {
                    let _ = self.conn.execute_batch(&self.rollback);
                }
            }
        }
        let (begin, commit, rollback) = if self.conn.is_autocommit() {
            (
                "BEGIN IMMEDIATE".to_string(),
                "COMMIT".to_string(),
                "ROLLBACK".to_string(),
            )
        } else {
            let name = format!("orbit_unit_{}", SEQ.fetch_add(1, Ordering::Relaxed));
            (
                format!("SAVEPOINT {name}"),
                format!("RELEASE {name}"),
                format!("ROLLBACK TO {name}; RELEASE {name}"),
            )
        };
        self.conn.execute_batch(&begin).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("begin unit: {e}"))
            ))
        })?;
        let mut unit = Unit {
            conn: &self.conn,
            rollback,
            done: false,
        };
        let out = f(self)?;
        self.conn.execute_batch(&commit).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("commit unit: {e}"))
            ))
        })?;
        unit.done = true;
        Ok(out)
    }

    pub fn get_operation(&self, id: &str) -> Result<Option<OperationRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, machine, kind, status, reason_code, reason, remediation, tx_hash, detail_json, created_unix, updated_unix FROM operations WHERE id = ?1")
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare op: {}", e)))))?;
        stmt.query_row(params![id], operation_from_row)
            .optional()
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query op: {}", e))
                ))
            })
    }

    /// One page of the operations ledger. See [`OperationQuery`].
    ///
    /// `list_operations` and `list_incomplete_operations` are the same read
    /// with `incomplete_only` flipped.
    pub fn operations_page(&self, q: OperationQuery<'_>) -> Result<Vec<OperationRow>> {
        let closed = if q.incomplete_only {
            // A const, never caller input -- see `OperationQuery::incomplete_only`.
            format!(
                " AND status NOT IN {}",
                crate::reliability::CLOSED_STATUSES_SQL
            )
        } else {
            String::new()
        };
        let mut stmt = self.conn.prepare(&format!("SELECT id, machine, kind, status, reason_code, reason, remediation, tx_hash, detail_json, created_unix, updated_unix FROM operations WHERE updated_unix >= ?1 AND (?2 IS NULL OR status = ?2) AND (?3 IS NULL OR machine = ?3) AND (?4 IS NULL OR updated_unix < ?4 OR (updated_unix = ?4 AND id < ?5)){closed} ORDER BY updated_unix DESC, id DESC LIMIT ?6"))
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare operations page: {e}")))))?;
        stmt.query_map(
            params![
                q.since,
                q.status,
                q.machine,
                q.before.map(|v| v.0),
                q.before.map(|v| v.1),
                q.limit
            ],
            operation_from_row,
        )
        .map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("query operations page: {e}"))
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("read operations page: {e}"))
            ))
        })
    }

    /// Every operation a resolver can still act on — the reconcile work list.
    /// Matches `reliability::is_resolvable` / `RESOLVABLE_STATUSES_SQL`;
    /// deliberately NARROWER than "not closed", because a terminal row that
    /// stays visible must not be re-read on every tick forever.
    pub fn pending_operations(&self) -> Result<Vec<OperationRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, machine, kind, status, reason_code, reason, remediation, tx_hash, detail_json, created_unix, updated_unix \
                      FROM operations WHERE status IN ('pending','send_unconfirmed') ORDER BY updated_unix ASC")
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare pending ops: {}", e)))))?;
        let rows = stmt.query_map([], operation_from_row).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("query pending ops: {}", e))
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("collect pending ops: {}", e))
            ))
        })
    }

    /// Every operation carrying a saved send slot (`broadcast_probe`), at any
    /// status. The cancel uses it to tell whether another send holds a slot.
    /// Every operation of one `kind`, at any status (the cancel's check
    /// for operator sends that carry no slot marker).
    pub fn operations_of_kind(&self, kind: &str) -> Result<Vec<OperationRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, machine, kind, status, reason_code, reason, remediation, tx_hash, detail_json, created_unix, updated_unix \
                      FROM operations WHERE kind = ?1")
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare ops of kind: {}", e)))))?;
        let rows = stmt
            .query_map(params![kind], operation_from_row)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query ops of kind: {}", e))
                ))
            })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("collect ops of kind: {}", e))
            ))
        })
    }

    pub fn probe_operations(&self) -> Result<Vec<OperationRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, machine, kind, status, reason_code, reason, remediation, tx_hash, detail_json, created_unix, updated_unix \
                      FROM operations WHERE detail_json LIKE '%\"broadcast_probe\"%' OR detail_json LIKE '%\"first_send\"%'")
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare probe ops: {}", e)))))?;
        let rows = stmt.query_map([], operation_from_row).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("query probe ops: {}", e))
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("collect probe ops: {}", e))
            ))
        })
    }

    /// Every operation whose broadcast hash is `tx_hash`, at ANY status.
    ///
    /// The correlation that makes "one burn, one row" enforceable: a CCTP
    /// burn can reach the ledger via the pipeline (at broadcast) and via
    /// boot-time discovery, with different row ids, but both know the
    /// broadcast hash.
    ///
    /// Deliberately NOT restricted to pending rows: rediscovering a settled
    /// burn would create a second row that double-counts in-flight NAV.
    pub fn operations_by_tx_hash(&self, tx_hash: &str) -> Result<Vec<OperationRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, machine, kind, status, reason_code, reason, remediation, tx_hash, detail_json, created_unix, updated_unix \
                      FROM operations WHERE tx_hash = ?1 COLLATE NOCASE")
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare ops by tx: {}", e)))))?;
        let rows = stmt.query_map([tx_hash], operation_from_row).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("query ops by tx: {}", e))
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("collect ops by tx: {}", e))
            ))
        })
    }

    /// Count of operations by status — for health_check observability.
    pub fn operation_status_counts(&self) -> Result<std::collections::BTreeMap<String, u64>> {
        let mut stmt = self
            .conn
            .prepare("SELECT status, COUNT(*) FROM operations GROUP BY status")
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("prepare op counts: {}", e))
                ))
            })?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
            })
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query op counts: {}", e))
                ))
            })?;
        let mut out = std::collections::BTreeMap::new();
        for r in rows {
            let (k, v) = r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("op count row: {}", e))
                ))
            })?;
            out.insert(k, v);
        }
        Ok(out)
    }

    /// INSERT OR IGNORE; returns whether a new row was inserted.
    pub fn insert_event(&self, row: &EventRow) -> Result<bool> {
        let n = self
            .conn
            .execute(
                "INSERT OR IGNORE INTO events (machine, block, tx_hash, log_index, kind, initiator, payload_json, ts_unix) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    row.machine,
                    row.block as i64,
                    row.tx_hash,
                    row.log_index as i64,
                    row.kind,
                    row.initiator,
                    row.payload_json,
                    row.ts_unix
                ],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("insert event: {}", e)))))?;
        Ok(n > 0)
    }

    /// The module's saved role events for `machine`: operator and guardian added/removed,
    /// plus the older rows that saved a guardian event as "unknown" (only its topic0,
    /// listed in `legacy_topics`), oldest first.
    pub fn role_events(&self, machine: &str, legacy_topics: &[String]) -> Result<Vec<EventRow>> {
        self.own_history(machine)?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT machine, block, tx_hash, log_index, kind, initiator, payload_json, ts_unix \
                 FROM events WHERE machine = ?1 AND (kind IN \
                 ('OperatorAdded','OperatorRemoved','GuardianAdded','GuardianRemoved') \
                 OR (kind = 'unknown' AND json_extract(payload_json, '$.topic0') IN \
                 (SELECT value FROM json_each(?2)))) \
                 ORDER BY block ASC, log_index ASC",
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("prepare role events: {}", e))
                ))
            })?;
        let topics = serde_json::to_string(legacy_topics).unwrap_or_else(|_| "[]".into());
        let rows = stmt
            .query_map(params![machine, topics], event_from_row)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query role events: {}", e))
                ))
            })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("read role events: {}", e))
            ))
        })
    }

    pub fn events_between(
        &self,
        machine: &str,
        from_block: u64,
        to_block: u64,
        limit: usize,
    ) -> Result<Vec<EventRow>> {
        self.own_history(machine)?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT machine, block, tx_hash, log_index, kind, initiator, payload_json, ts_unix \
                 FROM events WHERE machine = ?1 AND block >= ?2 AND block <= ?3 \
                 ORDER BY block ASC, log_index ASC LIMIT ?4",
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("prepare events: {}", e))
                ))
            })?;
        // Clamp: a naive `u64::MAX as i64` is -1 and silently empties the range.
        let from_i = from_block.min(i64::MAX as u64) as i64;
        let to_i = to_block.min(i64::MAX as u64) as i64;
        let rows = stmt
            .query_map(params![machine, from_i, to_i, limit as i64], |row| {
                Ok(EventRow {
                    machine: row.get(0)?,
                    block: row.get::<_, i64>(1)? as u64,
                    tx_hash: row.get(2)?,
                    log_index: row.get::<_, i64>(3)? as u64,
                    kind: row.get(4)?,
                    initiator: row.get(5)?,
                    payload_json: row.get(6)?,
                    ts_unix: row.get(7)?,
                })
            })
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query events: {}", e))
                ))
            })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("row: {}", e))
                ))
            })?);
        }
        Ok(out)
    }

    /// Events for get_history: chain rows match by block range, synthetic
    /// rows (block 0 sentinels — review lifecycle, budget reconciliation,
    /// derived-state transitions) match by their wall-clock timestamp so they
    /// are visible in time-windowed views.
    pub fn events_in_window(
        &self,
        machine: &str,
        from_block: u64,
        to_block: u64,
        from_unix: i64,
        to_unix: i64,
        limit: usize,
    ) -> Result<Vec<EventRow>> {
        self.own_history(machine)?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT machine, block, tx_hash, log_index, kind, initiator, payload_json, ts_unix \
                 FROM events WHERE machine = ?1 AND ((block >= ?2 AND block <= ?3) \
                 OR (block = 0 AND ts_unix IS NOT NULL AND ts_unix >= ?4 AND ts_unix <= ?5)) \
                 ORDER BY block ASC, log_index ASC LIMIT ?6",
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("prepare events window: {}", e))
                ))
            })?;
        let from_i = from_block.min(i64::MAX as u64) as i64;
        let to_i = to_block.min(i64::MAX as u64) as i64;
        let rows = stmt
            .query_map(
                params![machine, from_i, to_i, from_unix, to_unix, limit as i64],
                event_from_row,
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query events window: {}", e))
                ))
            })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("row: {}", e))
                ))
            })?);
        }
        Ok(out)
    }

    pub fn events_in_window_latest(
        &self,
        machine: &str,
        from_block: u64,
        to_block: u64,
        from_unix: i64,
        to_unix: i64,
        limit: usize,
    ) -> Result<Vec<EventRow>> {
        self.own_history(machine)?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT machine, block, tx_hash, log_index, kind, initiator, payload_json, ts_unix \
                 FROM events WHERE machine = ?1 AND ((block >= ?2 AND block <= ?3) \
                 OR (block = 0 AND ts_unix IS NOT NULL AND ts_unix >= ?4 AND ts_unix <= ?5)) \
                 ORDER BY COALESCE(ts_unix, 0) DESC, block DESC, tx_hash DESC, log_index DESC LIMIT ?6",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare events window: {}", e)))))?;
        let from_i = from_block.min(i64::MAX as u64) as i64;
        let to_i = to_block.min(i64::MAX as u64) as i64;
        let rows = stmt
            .query_map(
                params![machine, from_i, to_i, from_unix, to_unix, limit as i64],
                event_from_row,
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query events window: {}", e))
                ))
            })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("row: {}", e))
                ))
            })?);
        }
        Ok(out)
    }

    /// Upsert the event-sync checkpoint for a machine.
    pub fn set_checkpoint(&self, machine: &str, block: u64) -> Result<()> {
        self.own_history(machine)?;
        self.conn
            .execute(
                "INSERT INTO checkpoints (machine, last_block) VALUES (?1, ?2) \
                 ON CONFLICT(machine) DO UPDATE SET last_block = ?2",
                params![machine, block as i64],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("set checkpoint: {}", e))
                ))
            })?;
        Ok(())
    }

    pub fn record_spend(&self, row: &SpendRow) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO policy_spend (machine, ts_unix, kind, notional_raw, ref_id, recipient) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    row.machine,
                    row.ts_unix,
                    row.kind,
                    row.notional_raw,
                    row.ref_id,
                    row.recipient
                ],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("record spend: {}", e)))))?;
        Ok(())
    }

    /// Release a previously charged spend (tx dropped/reverted): inserts a
    /// `release` row mirroring the charge's notional. Idempotent per charge:
    /// releases never outnumber charges for a ref_id.
    /// Returns the released notional, or None when there was nothing to release.
    pub fn release_spend(
        &self,
        machine: &str,
        ref_id: &str,
        now_unix: i64,
    ) -> Result<Option<String>> {
        Ok(
            match self.release_spend_settled(machine, ref_id, now_unix)? {
                SpendSettlement::Released { notional } => Some(notional),
                SpendSettlement::Discarded(hold) => Some(hold.notional_raw),
                SpendSettlement::Nothing => None,
            },
        )
    }

    /// [`Self::release_spend`], saying WHICH settlement happened, so a
    /// reopened send can restore exactly that.
    pub fn release_spend_settled(
        &self,
        machine: &str,
        ref_id: &str,
        now_unix: i64,
    ) -> Result<SpendSettlement> {
        let charged: Option<(String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT notional_raw, recipient FROM policy_spend WHERE machine = ?1 AND ref_id = ?2 AND kind != 'release' ORDER BY rowid DESC LIMIT 1",
                params![machine, ref_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("lookup spend: {}", e)))))?;
        let discard = |s: &Self| -> Result<SpendSettlement> {
            Ok(match s.take_policy_reservation(machine, ref_id)? {
                Some(hold) => SpendSettlement::Discarded(hold),
                None => SpendSettlement::Nothing,
            })
        };
        let Some((notional, recipient)) = charged else {
            // Reconciliation may establish non-execution before an uncertain
            // send has ever become a completed spend row.
            return discard(self);
        };
        // Netted per operation. A charge already released has nothing
        // left to release; a later send under the same ID (charged again)
        // does, and so does its still-unsettled hold.
        let (charges, releases): (i64, i64) = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(kind != 'release'), 0), COALESCE(SUM(kind = 'release'), 0) FROM policy_spend WHERE machine = ?1 AND ref_id = ?2",
                params![machine, ref_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("check release: {}", e)))))?;
        if releases >= charges {
            return discard(self);
        }
        self.record_spend(&SpendRow {
            machine: machine.to_string(),
            ts_unix: now_unix,
            kind: "release".into(),
            notional_raw: notional.clone(),
            ref_id: ref_id.to_string(),
            recipient,
        })?;
        Ok(SpendSettlement::Released { notional })
    }

    /// The timestamp of the CHARGE a release row pairs with (by `ref_id`).
    /// `None` = no charge exists for the ref — an orphaned release. The 24h
    /// netting needs this: a release only cancels spend the window actually
    /// counted, so a release whose charge aged out of the window must not
    /// subtract from it (yesterday's dropped deployment is not today's
    /// headroom).
    pub fn charge_ts(&self, machine: &str, ref_id: &str) -> Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT ts_unix FROM policy_spend WHERE machine = ?1 AND ref_id = ?2 AND kind != 'release' \
                 UNION ALL SELECT ts_unix FROM policy_reservations WHERE machine = ?1 AND ref_id = ?2 LIMIT 1",
                params![machine, ref_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("lookup charge ts: {}", e)))))
    }

    /// Executions whose fate the chain has not settled (`dropped`,
    /// `unknown_broadcast`, `pending`): the reconcile pass's work list.
    pub fn unresolved_executions(&self, machine: &str) -> Result<Vec<ExecutionRow>> {
        let mut stmt = self
            .conn
            .prepare(
                &format!(
                    "SELECT idempotency_key, machine, initiator, sim_receipt_id, tx_hash, status, gas_used, block, decoded_events_json, result_json, ts_unix, policy_json                  FROM executions WHERE machine = ?1 AND status IN {}",
                    crate::broadcast_outcome::UNRESOLVED_EXEC_STATUSES_SQL
                ),
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare dropped: {}", e)))))?;
        let rows = stmt
            .query_map(params![machine], execution_from_row)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query dropped: {}", e))
                ))
            })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("row: {}", e))
                ))
            })?);
        }
        Ok(out)
    }

    /// Whether this Safe sent something a reading at `block`, begun at `began_unix`, can miss: a
    /// send mined after that block, one the chain has not settled, or one whose outcome only a
    /// person can tell or told since. Reverted and lost sends changed nothing.
    pub fn sent_since_reading(&self, machine: &str, block: u64, began_unix: i64) -> Result<bool> {
        let unsaved = self.unsaved_where(|r| {
            r.machine == machine
                && !matches!(r.status.as_str(), "reverted" | "lost")
                && r.block.map_or(r.ts_unix >= began_unix, |b| b > block)
        });
        if !unsaved.is_empty() {
            return Ok(true);
        }
        self.conn
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM executions WHERE machine = ?1 AND (status IN {} \
                       OR (status NOT IN ('reverted','lost') \
                           AND (block > ?2 OR (block IS NULL AND ts_unix >= ?3))))) \
                     OR EXISTS(SELECT 1 FROM operations o WHERE o.machine = ?1 \
                       AND json_valid(o.detail_json) \
                       AND json_extract(o.detail_json, '$.broadcast_probe') IS NOT NULL \
                       AND json_extract(o.detail_json, '$.broadcast_probe.target') IS NOT 'dev' \
                       AND (o.status IN {} OR (o.status IN ('manual_check_required','executed_attested') \
                           AND o.updated_unix >= ?3)) \
                       AND NOT EXISTS(SELECT 1 FROM executions e WHERE e.idempotency_key = o.id))",
                    crate::broadcast_outcome::UNRESOLVED_EXEC_STATUSES_SQL,
                    crate::reliability::RESOLVABLE_STATUSES_SQL,
                ),
                params![machine, block, began_unix],
                |r| r.get(0),
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("sends since a reading: {}", e))
                ))
            })
    }

    /// Record a reconciled execution's receipt block. Only fills a
    /// missing block; a block already recorded is never rewritten.
    pub fn set_execution_block(&self, idempotency_key: &str, block: u64) -> Result<()> {
        if self.change_unsaved(idempotency_key, |r| r.block = r.block.or(Some(block))) {
            return Ok(());
        }
        self.conn
            .execute(
                "UPDATE executions SET block = ?2 WHERE idempotency_key = ?1 AND block IS NULL",
                params![idempotency_key, block as i64],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("set execution block: {}", e))
                ))
            })?;
        Ok(())
    }

    /// Replace an execution's stored result payload (the Core
    /// transfer verdict is known only after the row is written).
    pub fn set_execution_result_json(
        &self,
        idempotency_key: &str,
        result_json: &str,
    ) -> Result<()> {
        if self.change_unsaved(idempotency_key, |r| r.result_json = result_json.into()) {
            return Ok(());
        }
        self.conn
            .execute(
                "UPDATE executions SET result_json = ?2 WHERE idempotency_key = ?1",
                params![idempotency_key, result_json],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("set execution result: {}", e))
                ))
            })?;
        Ok(())
    }

    pub fn set_execution_status(&self, idempotency_key: &str, status: &str) -> Result<()> {
        if self.change_unsaved(idempotency_key, |r| r.status = status.into()) {
            return Ok(());
        }
        self.conn
            .execute(
                "UPDATE executions SET status = ?2 WHERE idempotency_key = ?1",
                params![idempotency_key, status],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("set execution status: {}", e))
                ))
            })?;
        Ok(())
    }

    pub fn spends_since(&self, machine: &str, since_unix: i64) -> Result<Vec<SpendRow>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT machine, ts_unix, kind, notional_raw, ref_id, recipient FROM policy_spend \
                 WHERE machine = ?1 AND ts_unix >= ?2 \
                 UNION ALL SELECT machine, ts_unix, kind, notional_raw, ref_id, recipient FROM policy_reservations \
                 WHERE machine = ?1 AND ts_unix >= ?2 ORDER BY ts_unix ASC",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare spends: {}", e)))))?;
        let rows = stmt
            .query_map(params![machine, since_unix], |row| {
                Ok(SpendRow {
                    machine: row.get(0)?,
                    ts_unix: row.get(1)?,
                    kind: row.get(2)?,
                    notional_raw: row.get(3)?,
                    ref_id: row.get(4)?,
                    recipient: row.get(5)?,
                })
            })
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query spends: {}", e))
                ))
            })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("row: {}", e))
                ))
            })?);
        }
        Ok(out)
    }

    /// The execution ledger, newest first: every broadcast execution (this
    /// table only holds rows once a tx was sent — attempts that failed before
    /// that live in `operations`). `machine = None` = every safe. Bounded by
    /// `since_unix` and `limit`; the caller enforces the cap.
    pub fn executions(
        &self,
        machine: Option<&str>,
        since_unix: i64,
        limit: u32,
    ) -> Result<Vec<ExecutionRow>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT idempotency_key, machine, initiator, sim_receipt_id, tx_hash, status, gas_used, block, decoded_events_json, result_json, ts_unix, policy_json \
                 FROM executions WHERE (?1 IS NULL OR machine = ?1) AND ts_unix >= ?2 \
                 ORDER BY ts_unix DESC, idempotency_key DESC LIMIT ?3",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare executions: {}", e)))))?;
        let rows = stmt
            .query_map(params![machine, since_unix, limit], execution_from_row)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query executions: {}", e))
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("read executions: {}", e))
                ))
            })?;
        Ok(self.with_unsaved(rows, limit, |r| {
            machine.is_none_or(|m| r.machine == m) && r.ts_unix >= since_unix
        }))
    }

    pub fn executions_page(
        &self,
        machine: Option<&str>,
        since: i64,
        before: Option<(i64, &str)>,
        limit: u32,
    ) -> Result<Vec<ExecutionRow>> {
        let mut stmt = self.conn.prepare("SELECT idempotency_key, machine, initiator, sim_receipt_id, tx_hash, status, gas_used, block, decoded_events_json, result_json, ts_unix, policy_json FROM executions WHERE (?1 IS NULL OR machine = ?1) AND ts_unix >= ?2 AND (?3 IS NULL OR ts_unix < ?3 OR (ts_unix = ?3 AND idempotency_key < ?4)) ORDER BY ts_unix DESC, idempotency_key DESC LIMIT ?5")
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare executions page: {e}")))))?;
        let rows = stmt
            .query_map(
                params![
                    machine,
                    since,
                    before.map(|v| v.0),
                    before.map(|v| v.1),
                    limit
                ],
                execution_from_row,
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query executions page: {e}"))
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("read executions page: {e}"))
                ))
            })?;
        Ok(self.with_unsaved(rows, limit, |r| {
            machine.is_none_or(|m| r.machine == m)
                && r.ts_unix >= since
                && before.is_none_or(|b| (r.ts_unix, r.idempotency_key.as_str()) < b)
        }))
    }

    /// Executions across EVERY machine in the window: cadence is a fleet
    /// property ("at most four actions an hour" means four, not four per
    /// safe).
    pub fn executions_since_all(&self, since_unix: i64) -> Result<u64> {
        let n: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM (SELECT machine, idempotency_key AS ref_id FROM executions WHERE ts_unix >= ?1 \
                 UNION SELECT machine, ref_id FROM policy_reservations WHERE ts_unix >= ?1)",
                params![since_unix],
                |row| row.get(0),
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("count executions (fleet): {}", e)))))?;
        Ok(n as u64)
    }

    /// When each action counted by [`Self::executions_since`] (or, with no machine, by
    /// [`Self::executions_since_all`]) last counted, oldest first: an action leaves the rolling
    /// window an hour after its latest row. Same rows, same deduplication as the counts.
    pub fn execution_times_since(
        &self,
        machine: Option<&str>,
        since_unix: i64,
    ) -> Result<Vec<i64>> {
        let sql = "SELECT MAX(ts) FROM (\
             SELECT machine AS m, idempotency_key AS r, ts_unix AS ts FROM executions WHERE ts_unix >= ?1 AND (?2 IS NULL OR machine = ?2) \
             UNION ALL SELECT machine, ref_id, ts_unix FROM policy_reservations WHERE ts_unix >= ?1 AND (?2 IS NULL OR machine = ?2)) \
             GROUP BY m, r ORDER BY 1";
        let mut stmt = self.conn.prepare(sql).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("execution times: {}", e))
            ))
        })?;
        let rows = stmt
            .query_map(params![since_unix, machine], |row| row.get::<_, i64>(0))
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("execution times: {}", e))
                ))
            })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("execution times: {}", e))
                ))
            })
    }

    pub fn executions_since(&self, machine: &str, since_unix: i64) -> Result<u64> {
        let n: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM (SELECT idempotency_key AS ref_id FROM executions WHERE machine = ?1 AND ts_unix >= ?2 \
                 UNION SELECT ref_id FROM policy_reservations WHERE machine = ?1 AND ts_unix >= ?2)",
                params![machine, since_unix],
                |row| row.get(0),
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("count executions: {}", e)))))?;
        Ok(n as u64)
    }

    pub fn insert_pending(&self, p: &PendingConfirmation) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO pending_confirmations (id, machine, call_spec_json, summary_json, sim_json, reason, initiator, created_unix, expires_unix, status, result_json, mode, resolve_after, target) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    p.id, p.machine, p.call_spec_json, p.summary_json, p.sim_json, p.reason,
                    p.initiator, p.created_unix, p.expires_unix, p.status, p.result_json, p.mode, p.resolve_after, p.target
                ],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("insert pending: {}", e)))))?;
        Ok(())
    }

    /// The review queued under the agent's own key, with the digest of the request it was made for.
    #[cfg(feature = "write")]
    pub(crate) fn pending_by_agent_key(
        &self,
        key: &str,
    ) -> Result<Option<(PendingConfirmation, String)>> {
        let found: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT id, COALESCE(agent_digest, '') FROM pending_confirmations \
                 WHERE agent_key = ?1 ORDER BY created_unix DESC LIMIT 1",
                params![key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query review by key: {}", e))
                ))
            })?;
        let Some((id, digest)) = found else {
            return Ok(None);
        };
        Ok(self.get_pending(&id)?.map(|p| (p, digest)))
    }

    /// Queues `p` under the agent's key, unless a review is already there: then that one is
    /// returned and nothing is written. Looked at and written in one step.
    #[cfg(feature = "write")]
    pub(crate) fn insert_pending_for_key(
        &self,
        p: &PendingConfirmation,
        key: &str,
        digest: &str,
    ) -> Result<Option<(PendingConfirmation, String)>> {
        self.atomically(|s| {
            if let Some(there) = s.pending_by_agent_key(key)? {
                return Ok(Some(there));
            }
            s.insert_pending(p)?;
            s.conn
                .execute(
                    "UPDATE pending_confirmations SET agent_key = ?2, agent_digest = ?3 WHERE id = ?1",
                    params![p.id, key, digest],
                )
                .map_err(|e| {
                    Error::Internal(eyre::eyre!(
                        "{}",
                        crate::redact::scrub(&format!("key of a review: {}", e))
                    ))
                })?;
            Ok(None)
        })
    }

    /// Veto-window reviews whose objection window has elapsed — due for
    /// automatic execution.
    pub fn due_veto_reviews(&self, now_unix: i64) -> Result<Vec<PendingConfirmation>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, machine, call_spec_json, summary_json, sim_json, reason, initiator, created_unix, expires_unix, status, result_json, mode, resolve_after, target \
                 FROM pending_confirmations \
                 WHERE status = 'pending' AND mode = 'veto_window' AND resolve_after IS NOT NULL AND resolve_after <= ?1",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare due reviews: {}", e)))))?;
        let rows = stmt
            .query_map(params![now_unix], pending_from_row)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query due reviews: {}", e))
                ))
            })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("row: {}", e))
                ))
            })?);
        }
        Ok(out)
    }

    pub fn get_pending(&self, id: &str) -> Result<Option<PendingConfirmation>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, machine, call_spec_json, summary_json, sim_json, reason, initiator, created_unix, expires_unix, status, result_json, mode, resolve_after, target \
                 FROM pending_confirmations WHERE id = ?1",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare pending: {}", e)))))?;
        stmt.query_row(params![id], pending_from_row)
            .optional()
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query pending: {}", e))
                ))
            })
    }

    /// Flips overdue pending reviews to `expired`, writing a ReviewExpired
    /// lifecycle event per row — expiry must never be a silent status flip.
    /// Returns the rows that expired.
    pub fn expire_due_pending(&self, now_unix: i64) -> Result<Vec<PendingConfirmation>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, machine, call_spec_json, summary_json, sim_json, reason, initiator, created_unix, expires_unix, status, result_json, mode, resolve_after, target \
                 FROM pending_confirmations WHERE status = 'pending' AND expires_unix < ?1",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare due-expiry: {}", e)))))?;
        let rows = stmt
            .query_map(params![now_unix], pending_from_row)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query due-expiry: {}", e))
                ))
            })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("row: {}", e))
                ))
            })?);
        }
        self.expire_reviews(out, now_unix)
    }

    /// Ends `id` as expired, unless an approval claimed it or it ended meanwhile. False when it
    /// did: it isn't expired then.
    pub(crate) fn expire_pending(&self, id: &str) -> Result<bool> {
        self.conn
            .execute(
                "UPDATE pending_confirmations SET status = 'expired' WHERE id = ?1 AND status = 'pending'",
                params![id],
            )
            .map(|rows| rows == 1)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("expire pending: {}", e))
                ))
            })
    }

    /// Expires those of `due` that are still waiting, with their event, and returns them.
    fn expire_reviews(
        &self,
        due: Vec<PendingConfirmation>,
        now_unix: i64,
    ) -> Result<Vec<PendingConfirmation>> {
        let mut out = Vec::new();
        for p in due {
            if !self.expire_pending(&p.id)? {
                continue;
            }
            let _ = self.record_review_event(
                &p.machine,
                &p.id,
                "ReviewExpired",
                "expired",
                "system",
                serde_json::json!({
                    "reason": "review window expired with no recorded outcome",
                    "expires_unix": p.expires_unix,
                    "mode": p.mode,
                }),
                now_unix,
            );
            out.push(p);
        }
        Ok(out)
    }

    /// Recover reviews stranded mid-execution: a claimed row (`executing`)
    /// whose claimer died (process kill, poller restart, or the executor's own
    /// deadline between the claim and its terminal status) is otherwise
    /// unreachable: no sweep queries `executing` and `claim_pending` refuses
    /// non-`pending`. Rows claimed at or before `stale_after_unix` whose action
    /// was never sent flip back to `pending` (re-claimable). One whose action was
    /// sent, or may have been ([`Self::sent_review`]), takes the status of that
    /// send instead: it can't be approved or rejected again. While the ledger
    /// can't be read the row stays `executing`, and the next sweep looks again.
    /// Returns the changed rows, each with its new status.
    pub fn sweep_stranded_executing(
        &self,
        stale_after_unix: i64,
        now_unix: i64,
    ) -> Result<Vec<PendingConfirmation>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, machine, call_spec_json, summary_json, sim_json, reason, initiator, created_unix, expires_unix, status, result_json, mode, resolve_after, target \
                 FROM pending_confirmations WHERE status = 'executing' AND COALESCE(claimed_unix, created_unix) <= ?1",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare stranded sweep: {}", e)))))?;
        let rows = stmt
            .query_map([stale_after_unix], pending_from_row)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query stranded sweep: {}", e))
                ))
            })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("row: {}", e))
                ))
            })?);
        }
        // Age is judged from the claim, never from creation: a review approved long after it was
        // made is still being sent, and must not become rejectable meanwhile.
        let mut changed = Vec::new();
        for mut p in out {
            match self.sent_review(&p.id) {
                Ok(None) => {}
                Ok(Some(sent)) => {
                    self.settle_sent_review(&p, &sent, now_unix)?;
                    p.status = sent.status.into();
                    p.result_json = Some(sent.result_json);
                    changed.push(p);
                    continue;
                }
                Err(e) => {
                    tracing::warn!(pending_id = %p.id, error = %e, "can't tell whether this review was sent; it stays claimed until the next sweep");
                    continue;
                }
            }
            self.conn
                .execute(
                    "UPDATE pending_confirmations SET status = 'pending' WHERE id = ?1 AND status = 'executing'",
                    params![p.id],
                )
                .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("recover stranded: {}", e)))))?;
            let _ = self.record_review_event(
                &p.machine,
                &p.id,
                "ReviewRecovered",
                "recovered_from_executing",
                "system",
                serde_json::json!({
                    "reason": "claimed for execution but the claimer died before a terminal status, and the ledger shows no send — recovered to pending (re-approvable)",
                }),
                now_unix,
            );
            p.status = "pending".into();
            changed.push(p);
        }
        Ok(changed)
    }

    /// Gives each review whose outcome was open its real one, once the send's own row knows it: it
    /// went through, failed, or can't arrive any more. While the send may still arrive, or the
    /// ledger can't be read, the review stays open. A review of the last [`LATE_REVIEW_S`] that
    /// reads as failed or dropped is corrected too when its send went through after all. Returns
    /// the changed rows.
    pub fn settle_open_reviews(&self, now_unix: i64) -> Result<Vec<PendingConfirmation>> {
        let ids: Vec<(String, String)> = {
            let fail = |e: rusqlite::Error| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("open reviews: {}", e))
                ))
            };
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, status FROM pending_confirmations WHERE status IN ('unresolved', 'broadcast_pending') \
                          OR (status IN ('failed', 'dropped') AND created_unix >= ?1)",
                )
                .map_err(fail)?;
            let rows = stmt
                .query_map([now_unix - LATE_REVIEW_S], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(fail)?;
            rows.collect::<rusqlite::Result<_>>().map_err(fail)?
        };
        let open = |status: &str| matches!(status, "unresolved" | "broadcast_pending");
        let mut changed = Vec::new();
        for (id, was) in ids {
            let sent = match self.sent_review(&id) {
                Ok(Some(sent)) if sent.status == was => continue,
                Ok(Some(sent)) if !open(&was) && sent.status != "executed" => continue,
                Ok(None) if !open(&was) => continue,
                Ok(Some(sent)) if sent.status != "unresolved" => sent,
                Ok(None) if self.can_no_longer_arrive(&id) => {
                    let (status, kind) = ("dropped", "ReviewDropped");
                    SentReview {
                        status,
                        kind,
                        tx_hash: None,
                        result_json: serde_json::json!({
                            "idempotency_key": id, "status": status, "tx_hash": null,
                        })
                        .to_string(),
                    }
                }
                _ => continue,
            };
            let Some(mut p) = self.get_pending(&id)? else {
                continue;
            };
            self.settle_sent_review(&p, &sent, now_unix)?;
            p.status = sent.status.into();
            p.result_json = Some(sent.result_json);
            changed.push(p);
        }
        Ok(changed)
    }

    /// Whether the send under `id` is over without having reached the chain: no signed version of
    /// it is being watched any more. A row that can't be read, or none, proves nothing.
    pub(crate) fn can_no_longer_arrive(&self, id: &str) -> bool {
        use crate::reliability::{first_send, never_reached_chain, status as st};
        matches!(self.get_operation(id), Ok(Some(op))
            if (never_reached_chain(&op.status) || op.status == st::SETTLED)
                && first_send::of(&op).is_none())
    }

    /// What the ledger says became of review `id`'s action. `None`: it was never sent. The
    /// `executions` row is written only after the receipt wait; before that a send shows only in
    /// `operations`, so both are read. A review runs under its own id as the idempotency key.
    pub(crate) fn sent_review(&self, id: &str) -> Result<Option<SentReview>> {
        use crate::reliability::status as st;
        if let Some(row) = self.get_execution(id)? {
            // The same words an approved run ends with.
            let (status, kind) = match row.status.as_str() {
                "success" => ("executed", "ReviewExecuted"),
                "reverted" => ("failed", "ReviewFailed"),
                "dropped" | "lost" => ("dropped", "ReviewDropped"),
                "pending" => ("broadcast_pending", "ReviewBroadcastPending"),
                _ => ("unresolved", "ReviewUnresolved"),
            };
            return Ok(Some(SentReview {
                status,
                kind,
                tx_hash: row.tx_hash,
                result_json: row.result_json,
            }));
        }
        let Some(op) = self
            .get_operation(id)?
            .filter(crate::reliability::may_have_been_sent)
        else {
            return Ok(None);
        };
        // The review status, its event, and the status its stored result carries.
        let (status, kind, sent) = match op.status.as_str() {
            // A refunded bridge was sent; the refund is the bridge's own outcome.
            st::EXECUTED | st::EXECUTED_ATTESTED | st::DEV_COMPLETED | st::REFUNDED => {
                ("executed", "ReviewExecuted", "success")
            }
            st::REVERTED => ("failed", "ReviewFailed", "reverted"),
            st::NOT_ON_CHAIN | st::NEVER_BROADCAST | st::NOT_EXECUTED_ATTESTED | st::CANCELLED => {
                ("dropped", "ReviewDropped", "dropped")
            }
            _ => ("unresolved", "ReviewUnresolved", "unknown_broadcast"),
        };
        Ok(Some(SentReview {
            status,
            kind,
            result_json: serde_json::json!({
                "idempotency_key": id,
                "status": sent,
                "tx_hash": op.tx_hash,
            })
            .to_string(),
            tx_hash: op.tx_hash,
        }))
    }

    /// Give a claimed review the status of the send the ledger shows, with its lifecycle event.
    pub(crate) fn settle_sent_review(
        &self,
        p: &PendingConfirmation,
        sent: &SentReview,
        now_unix: i64,
    ) -> Result<()> {
        self.set_pending_status(&p.id, sent.status, Some(&sent.result_json))?;
        let _ = self.record_review_event(
            &p.machine,
            &p.id,
            sent.kind,
            // Its own mark: the run may have recorded a first "result" already, and a second event
            // under the same mark would be ignored.
            &format!("ledger-{}", sent.status),
            "system",
            serde_json::json!({
                "tx_hash": sent.tx_hash,
                "reason": "the status is what the record of the send says",
            }),
            now_unix,
        );
        Ok(())
    }

    /// Synthetic review-lifecycle event row (every pending-
    /// confirmation transition is a ledger event). `dedupe` disambiguates the
    /// sentinel tx_hash per transition; INSERT OR IGNORE keeps replays out.
    pub fn record_review_event(
        &self,
        machine: &str,
        pending_id: &str,
        kind: &str,
        dedupe: &str,
        initiator: &str,
        mut payload: serde_json::Value,
        now_unix: i64,
    ) -> Result<bool> {
        if let Some(obj) = payload.as_object_mut() {
            obj.entry("pending_id")
                .or_insert_with(|| serde_json::Value::String(pending_id.to_string()));
        }
        self.insert_event(&EventRow {
            machine: machine.to_string(),
            block: 0,
            tx_hash: format!("review:{pending_id}:{dedupe}"),
            log_index: 0,
            kind: kind.to_string(),
            initiator: initiator.to_string(),
            payload_json: payload.to_string(),
            ts_unix: Some(now_unix),
        })
    }

    /// Every lifecycle event recorded for one pending review, chronological.
    /// Matches all sentinel tx_hash forms: `review:<id>` (created),
    /// `review-outcome:<id>` (attested outcome), `review:<id>:<transition>`.
    pub fn events_for_review(&self, machine: &str, pending_id: &str) -> Result<Vec<EventRow>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT machine, block, tx_hash, log_index, kind, initiator, payload_json, ts_unix \
                 FROM events WHERE machine = ?1 AND (tx_hash = 'review:' || ?2 OR tx_hash = 'review-outcome:' || ?2 OR tx_hash LIKE 'review:' || ?2 || ':%') \
                 ORDER BY ts_unix ASC, rowid ASC",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare review events: {}", e)))))?;
        let rows = stmt
            .query_map(params![machine, pending_id], event_from_row)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query review events: {}", e))
                ))
            })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("row: {}", e))
                ))
            })?);
        }
        Ok(out)
    }

    /// Lists pending, unexpired confirmations; sweeps expired rows first
    /// (with lifecycle events — see `expire_due_pending`).
    pub fn list_pending(
        &self,
        machine: Option<&str>,
        now_unix: i64,
    ) -> Result<Vec<PendingConfirmation>> {
        self.expire_due_pending(now_unix)?;
        let (sql, machine_filter) = match machine {
            Some(m) => (
                "SELECT id, machine, call_spec_json, summary_json, sim_json, reason, initiator, created_unix, expires_unix, status, result_json, mode, resolve_after, target \
                 FROM pending_confirmations WHERE status = 'pending' AND machine = ?1 ORDER BY created_unix ASC",
                Some(m),
            ),
            None => (
                "SELECT id, machine, call_spec_json, summary_json, sim_json, reason, initiator, created_unix, expires_unix, status, result_json, mode, resolve_after, target \
                 FROM pending_confirmations WHERE status = 'pending' ORDER BY created_unix ASC",
                None,
            ),
        };
        let mut stmt = self.conn.prepare(sql).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("prepare list pending: {}", e))
            ))
        })?;
        let mut out = Vec::new();
        let collect = |rows: rusqlite::MappedRows<'_, _>| -> Result<Vec<PendingConfirmation>> {
            let mut v = Vec::new();
            for r in rows {
                v.push(r.map_err(|e| {
                    Error::Internal(eyre::eyre!(
                        "{}",
                        crate::redact::scrub(&format!("row: {}", e))
                    ))
                })?);
            }
            Ok(v)
        };
        match machine_filter {
            Some(m) => {
                let rows = stmt.query_map(params![m], pending_from_row).map_err(|e| {
                    Error::Internal(eyre::eyre!(
                        "{}",
                        crate::redact::scrub(&format!("query: {}", e))
                    ))
                })?;
                out.extend(collect(rows)?);
            }
            None => {
                let rows = stmt.query_map([], pending_from_row).map_err(|e| {
                    Error::Internal(eyre::eyre!(
                        "{}",
                        crate::redact::scrub(&format!("query: {}", e))
                    ))
                })?;
                out.extend(collect(rows)?);
            }
        }
        Ok(out)
    }

    /// Atomically CLAIM a pending confirmation for execution: transition it
    /// `pending → executing` in one statement, and return whether THIS caller
    /// won. `false` means it was already claimed (or is terminal).
    ///
    /// Guards against a double-execute: `run_confirmed` does seconds of async
    /// work before executing, so unsynchronized callers (owner page, tool,
    /// veto poller) could all pass a read-only `status == "pending"` check. A
    /// single conditional `UPDATE … WHERE status = 'pending'` closes the
    /// window: the losers see `executing` and back off.
    ///
    /// `now_unix` is stored as the claim's time. It names this claim in [`Self::renew_claim`] and
    /// [`Self::release_claim`].
    pub fn claim_pending(&self, id: &str, now_unix: i64) -> Result<bool> {
        let rows = self
            .conn
            .execute(
                "UPDATE pending_confirmations SET status = 'executing', claimed_unix = ?2 \
                 WHERE id = ?1 AND status = 'pending'",
                params![id, now_unix],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("claim pending: {}", e))
                ))
            })?;
        Ok(rows == 1)
    }

    /// The last step before a send: `true` only when the claim taken at `claimed_unix` still holds
    /// the review; its time then becomes `now_unix`. `false` means it was given back or rejected
    /// meanwhile, and nothing may be sent for it.
    pub fn renew_claim(&self, id: &str, claimed_unix: i64, now_unix: i64) -> Result<bool> {
        self.conn
            .execute(
                "UPDATE pending_confirmations SET claimed_unix = ?3 \
                 WHERE id = ?1 AND status = 'executing' AND claimed_unix = ?2",
                params![id, claimed_unix, now_unix],
            )
            .map(|rows| rows == 1)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("renew claim: {}", e))
                ))
            })
    }

    /// Give a claimed review back (`executing → pending`) when nothing was sent for it. Only the
    /// claim taken at `claimed_unix` can. A review that runs by itself is due again at
    /// `next_unix`, not at once.
    pub fn release_claim(&self, id: &str, claimed_unix: i64, next_unix: i64) -> Result<bool> {
        self.conn
            .execute(
                "UPDATE pending_confirmations SET status = 'pending', claimed_unix = NULL, \
                 resolve_after = CASE WHEN resolve_after IS NULL THEN NULL ELSE MAX(resolve_after, ?3) END \
                 WHERE id = ?1 AND status = 'executing' AND claimed_unix = ?2",
                params![id, claimed_unix, next_unix],
            )
            .map(|rows| rows == 1)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("release claim: {}", e))
                ))
            })
    }

    /// Reject a review that still waits (`pending → objected`), in one statement. `false` means it
    /// no longer waits (an approval took it, or it ended), and nothing was changed.
    pub fn object_pending(&self, id: &str, result_json: Option<&str>) -> Result<bool> {
        self.conn
            .execute(
                "UPDATE pending_confirmations SET status = 'objected', result_json = COALESCE(?2, result_json) \
                 WHERE id = ?1 AND status = 'pending'",
                params![id, result_json],
            )
            .map(|rows| rows == 1)
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("object pending: {}", e))
                ))
            })
    }

    /// Test only: damage the ledger, so that reading it fails.
    #[cfg(all(test, feature = "write"))]
    pub fn run_sql_for_tests(&self, sql: &str) {
        self.conn.execute_batch(sql).unwrap();
    }

    /// Test only: how many rows a table has.
    #[cfg(all(test, feature = "write"))]
    pub fn rows_for_tests(&self, table: &str) -> i64 {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        self.conn.query_row(&sql, [], |r| r.get(0)).unwrap()
    }

    /// Test only: change a review's stored call (a call changed
    /// after the owner was asked must be refused).
    /// As if this operation had been recorded and last written `by_s` seconds earlier.
    #[cfg(test)]
    pub fn backdate_operation_for_tests(&self, id: &str, by_s: i64) -> Result<()> {
        self.conn
            .execute(
                "UPDATE operations SET created_unix = created_unix - ?2, updated_unix = updated_unix - ?2 WHERE id = ?1",
                params![id, by_s],
            )
            .map_err(|e| Error::Internal(e.into()))?;
        Ok(())
    }

    #[cfg(test)]
    pub fn replace_pending_call_for_tests(&self, id: &str, call_spec_json: &str) -> Result<()> {
        self.conn
            .execute(
                "UPDATE pending_confirmations SET call_spec_json = ?1 WHERE id = ?2",
                params![call_spec_json, id],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("replace pending call: {}", e))
                ))
            })?;
        Ok(())
    }

    pub fn set_pending_status(
        &self,
        id: &str,
        status: &str,
        result_json: Option<&str>,
    ) -> Result<()> {
        self.conn
            .execute(
                "UPDATE pending_confirmations SET status = ?2, result_json = COALESCE(?3, result_json) WHERE id = ?1",
                params![id, status, result_json],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("set pending status: {}", e)))))?;
        Ok(())
    }

    /// Whether anything of this Safe is still open: a review waiting or running, an operation that
    /// may still do something or whose outcome isn't known, or a send the chain hasn't settled. An
    /// attempt that never sent anything and can no longer run isn't open.
    pub fn has_open_work(&self, machine: &str, now_unix: i64) -> Result<bool> {
        let failed = |e: rusqlite::Error| Error::Internal(e.into());
        let open: bool = self
            .conn
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM pending_confirmations WHERE machine = ?1 \
                       AND (status = 'executing' OR (status = 'pending' AND expires_unix >= ?2))) \
                     OR EXISTS(SELECT 1 FROM executions WHERE machine = ?1 AND status IN {})",
                    crate::broadcast_outcome::UNRESOLVED_EXEC_STATUSES_SQL,
                ),
                params![machine, now_unix],
                |r| r.get(0),
            )
            .map_err(failed)?;
        if open {
            return Ok(true);
        }
        let left = self.operations_page(OperationQuery {
            machine: Some(machine),
            since: 0,
            limit: u32::MAX,
            incomplete_only: true,
            ..Default::default()
        })?;
        // A lost connection may hide a send, unless it is shown that nothing was signed. It counts
        // for a week, so that it never keeps a wallet connected for good.
        let week_ago = now_unix - crate::reliability::SETTLE_AFTER_S;
        Ok(left.iter().any(|row| {
            !crate::reliability::is_settleable(&row.status)
                || (row.status == crate::reliability::status::RPC_UNAVAILABLE
                    && row.updated_unix >= week_ago
                    && !crate::reliability::not_sent::is_over(self, row))
        }))
    }

    pub fn count_pending_confirmations(&self, machine: &str, now_unix: i64) -> Result<u64> {
        let n: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM pending_confirmations WHERE machine = ?1 AND status = 'pending' AND expires_unix >= ?2",
                params![machine, now_unix],
                |row| row.get(0),
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("count pending: {}", e)))))?;
        Ok(n as u64)
    }

    // ── circuit breaker ─────────────────────────────────────────

    pub fn insert_bleed_observation(&self, r: &BleedObsRow) -> Result<()> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO bleed_observations (machine, ts_unix, ref_id, kind, realized_loss_raw, max_allowed_loss_raw, detail_json) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![r.machine, r.ts_unix, r.ref_id, r.kind, r.realized_loss_raw, r.max_allowed_loss_raw, r.detail_json],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("insert bleed obs: {}", e)))))?;
        Ok(())
    }

    /// Oldest first. Two records made in the same second come in the
    /// order they were recorded (a replaced record counts as recorded when
    /// it was replaced), so "the more recent record" is never arbitrary.
    pub fn bleed_observations_since(
        &self,
        machine: &str,
        since_unix: i64,
    ) -> Result<Vec<BleedObsRow>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT machine, ts_unix, ref_id, kind, realized_loss_raw, max_allowed_loss_raw, detail_json \
                 FROM bleed_observations WHERE machine = ?1 AND ts_unix >= ?2 ORDER BY ts_unix ASC, rowid ASC",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare bleed obs: {}", e)))))?;
        let rows = stmt
            .query_map(params![machine, since_unix], |row| {
                Ok(BleedObsRow {
                    machine: row.get(0)?,
                    ts_unix: row.get(1)?,
                    ref_id: row.get(2)?,
                    kind: row.get(3)?,
                    realized_loss_raw: row.get(4)?,
                    max_allowed_loss_raw: row.get(5)?,
                    detail_json: row.get(6)?,
                })
            })
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query bleed obs: {}", e))
                ))
            })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("row: {}", e))
                ))
            })?);
        }
        Ok(out)
    }

    /// Owner reset forgives the reviewed window: without this, the same
    /// observations would immediately re-trip (escalated) after a reset.
    pub fn delete_bleed_observations_before(&self, machine: &str, before_unix: i64) -> Result<()> {
        self.conn
            .execute(
                "DELETE FROM bleed_observations WHERE machine = ?1 AND ts_unix <= ?2",
                params![machine, before_unix],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("delete bleed obs: {}", e))
                ))
            })?;
        Ok(())
    }

    /// Puts `new` in the place of `old`, whose loss only the module had checked, with its time: a
    /// loss measured late counts from when its action happened. `false`: the record isn't as it was
    /// read, so nothing changes.
    #[cfg(feature = "write")]
    pub fn put_open_loss(&self, old: &BleedObsRow, new: &BleedObsRow) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE bleed_observations SET ts_unix = ?4, realized_loss_raw = ?5, max_allowed_loss_raw = ?6, detail_json = ?7 \
             WHERE machine = ?1 AND ref_id = ?2 AND kind = 'checked_on_chain' AND detail_json = ?3 AND realized_loss_raw = ?8",
            params![old.machine, old.ref_id, old.detail_json, new.ts_unix, new.realized_loss_raw, new.max_allowed_loss_raw, new.detail_json, old.realized_loss_raw],
        );
        changed.map(|n| n == 1).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("put open loss: {e}"))
            ))
        })
    }

    /// Puts each second record in the place of the first, with its time, or none of them.
    #[cfg(feature = "write")]
    pub fn move_losses(&self, moved: &[(BleedObsRow, BleedObsRow)]) -> Result<()> {
        let fail = |e: rusqlite::Error| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("move losses: {e}"))
            ))
        };
        let tx = self.conn.unchecked_transaction().map_err(fail)?;
        for (old, new) in moved {
            tx.execute(
                "UPDATE bleed_observations SET ts_unix = ?5, detail_json = ?6 \
                 WHERE machine = ?1 AND ref_id = ?2 AND kind = ?3 AND detail_json = ?4",
                params![
                    old.machine,
                    old.ref_id,
                    old.kind,
                    old.detail_json,
                    new.ts_unix,
                    new.detail_json
                ],
            )
            .map_err(fail)?;
        }
        tx.commit().map_err(fail)
    }

    /// Replace an UNMEASURED observation with its re-measurement (or a
    /// stricter unmeasured row), in ONE transaction: the unmeasured row with
    /// this `ref_id` is deleted and the replacement inserted, or neither
    /// happens. A plain INSERT (not OR IGNORE), so a failed insert rolls the
    /// delete back and the hold stays. Errors when there was no such row.
    pub fn replace_unmeasured_observation(&self, r: &BleedObsRow) -> Result<()> {
        let fail = |e: rusqlite::Error| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("replace unmeasured obs: {}", e))
            ))
        };
        let tx = self.conn.unchecked_transaction().map_err(fail)?;
        let deleted = tx
            .execute(
                "DELETE FROM bleed_observations WHERE machine = ?1 AND ref_id = ?2 AND kind = 'unmeasured'",
                params![r.machine, r.ref_id],
            )
            .map_err(fail)?;
        if deleted != 1 {
            return Err(Error::Internal(eyre::eyre!(
                "no unmeasured observation {} to replace",
                r.ref_id
            )));
        }
        tx.execute(
            "INSERT INTO bleed_observations (machine, ts_unix, ref_id, kind, realized_loss_raw, max_allowed_loss_raw, detail_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![r.machine, r.ts_unix, r.ref_id, r.kind, r.realized_loss_raw, r.max_allowed_loss_raw, r.detail_json],
        )
        .map_err(fail)?;
        tx.commit().map_err(fail)
    }

    /// Delete one kind of observation for a machine (an owner reset
    /// lifts every unmeasured-loss hold). Returns how many rows went.
    pub fn delete_bleed_observations_of_kind(&self, machine: &str, kind: &str) -> Result<usize> {
        self.conn
            .execute(
                "DELETE FROM bleed_observations WHERE machine = ?1 AND kind = ?2",
                params![machine, kind],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("delete bleed obs: {}", e))
                ))
            })
    }

    /// The owner's breaker reset as ONE immediate transaction that
    /// clears exactly what the owner signed for: the open trip `trip` (or
    /// none) and the unmeasured observations `holds` (each `(ref_id,
    /// detail_json)`, sorted), and nothing else. When the live state differs
    /// (another trip, a hold added or removed) nothing changes and the answer
    /// is `false`.
    pub fn owner_reset_exact(
        &self,
        machine: &str,
        trip: Option<i64>,
        holds: &[(String, String)],
        now_unix: i64,
        cleared_by: &str,
    ) -> Result<bool> {
        let fail = |e: rusqlite::Error| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("owner reset: {}", e))
            ))
        };
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(fail)?;
        let latest: Option<(i64, Option<i64>)> = tx
            .query_row(
                "SELECT id, cleared_unix FROM breaker_trips WHERE machine = ?1 \
                 ORDER BY tripped_unix DESC, id DESC LIMIT 1",
                params![machine],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(fail)?;
        let open = latest.and_then(|(id, cleared)| cleared.is_none().then_some(id));
        let mut live: Vec<(String, String)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT ref_id, detail_json FROM bleed_observations \
                     WHERE machine = ?1 AND kind = 'unmeasured'",
                )
                .map_err(fail)?;
            stmt.query_map(params![machine], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(fail)?
                .collect::<std::result::Result<_, _>>()
                .map_err(fail)?
        };
        live.sort();
        if open != trip || live != holds {
            return Ok(false);
        }
        tx.execute(
            "DELETE FROM bleed_observations WHERE machine = ?1 AND kind = 'unmeasured'",
            params![machine],
        )
        .map_err(fail)?;
        if let Some(id) = trip {
            tx.execute(
                "UPDATE breaker_trips SET cleared_unix = ?2, cleared_by = ?3 WHERE id = ?1 AND cleared_unix IS NULL",
                params![id, now_unix, cleared_by],
            )
            .map_err(fail)?;
            // The owner reviewed these losses: forgive the current window, as
            // the owner page's reset does.
            tx.execute(
                "DELETE FROM bleed_observations WHERE machine = ?1 AND ts_unix <= ?2",
                params![machine, now_unix],
            )
            .map_err(fail)?;
        }
        tx.commit().map_err(fail)?;
        Ok(true)
    }

    pub fn insert_breaker_trip(
        &self,
        machine: &str,
        tripped_unix: i64,
        reason: &str,
        evidence_json: &str,
        escalated: bool,
    ) -> Result<i64> {
        self.conn
            .execute(
                "INSERT INTO breaker_trips (machine, tripped_unix, reason, evidence_json, escalated) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![machine, tripped_unix, reason, evidence_json, escalated as i64],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("insert breaker trip: {}", e)))))?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn latest_breaker_trip(&self, machine: &str) -> Result<Option<BreakerTripRow>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, machine, tripped_unix, reason, evidence_json, escalated, cleared_unix, cleared_by \
                 FROM breaker_trips WHERE machine = ?1 ORDER BY tripped_unix DESC, id DESC LIMIT 1",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare latest trip: {}", e)))))?;
        stmt.query_row(params![machine], |row| {
            Ok(BreakerTripRow {
                id: row.get(0)?,
                machine: row.get(1)?,
                tripped_unix: row.get(2)?,
                reason: row.get(3)?,
                evidence_json: row.get(4)?,
                escalated: row.get::<_, i64>(5)? != 0,
                cleared_unix: row.get(6)?,
                cleared_by: row.get(7)?,
            })
        })
        .optional()
        .map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("query latest trip: {}", e))
            ))
        })
    }

    /// Any trip (cleared or not) recorded within `within_s` BEFORE `before_unix`
    /// — the re-trip escalation memory.
    pub fn breaker_trip_within(
        &self,
        machine: &str,
        before_unix: i64,
        within_s: u64,
    ) -> Result<bool> {
        let n: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM breaker_trips WHERE machine = ?1 AND tripped_unix < ?2 AND tripped_unix >= ?3",
                params![machine, before_unix, before_unix - within_s as i64],
                |row| row.get(0),
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("count trips: {}", e)))))?;
        Ok(n > 0)
    }

    pub fn clear_breaker_trip(&self, id: i64, cleared_unix: i64, cleared_by: &str) -> Result<()> {
        self.conn
            .execute(
                "UPDATE breaker_trips SET cleared_unix = ?2, cleared_by = ?3 WHERE id = ?1 AND cleared_unix IS NULL",
                params![id, cleared_unix, cleared_by],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("clear trip: {}", e)))))?;
        Ok(())
    }

    pub fn insert_proposal(&self, p: &MandateProposal) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO mandate_proposals (id, machine, mandate_toml, diff_json, created_unix, expires_unix, status) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![p.id, p.machine, p.mandate_toml, p.diff_json, p.created_unix, p.expires_unix, p.status],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("insert proposal: {}", e)))))?;
        Ok(())
    }

    /// The transport supplies provenance; it is never deserialized from MCP input.
    /// Insert, provenance and supersession commit together, including across
    /// independent connections to this database.
    pub fn insert_scoped_proposal(
        &self,
        p: &MandateProposal,
        origin: &str,
        scope: &str,
    ) -> Result<()> {
        if !matches!(origin, "owner_console" | "agent_mcp") {
            return Err(Error::Config("invalid proposal origin".into()));
        }
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| Error::Internal(e.into()))?;
        let active: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM mandate_proposals WHERE machine=?1 AND status='activating'",
                [&p.machine],
                |r| r.get(0),
            )
            .map_err(|e| Error::Internal(e.into()))?;
        if active != 0 {
            return Err(Error::Config(
                "mandate activation requires recovery before a new proposal".into(),
            ));
        }
        tx.execute("INSERT INTO mandate_proposals (id,machine,mandate_toml,diff_json,created_unix,expires_unix,status) VALUES (?1,?2,?3,?4,?5,?6,?7)", params![p.id,p.machine,p.mandate_toml,p.diff_json,p.created_unix,p.expires_unix,p.status]).map_err(|e| Error::Internal(e.into()))?;
        tx.execute("INSERT INTO mandate_proposal_metadata (proposal_id,origin,scope_json) VALUES (?1,?2,?3)", params![p.id,origin,scope]).map_err(|e| Error::Internal(e.into()))?;
        tx.execute("UPDATE mandate_proposals SET status='superseded' WHERE machine=?1 AND id!=?2 AND status='pending'", params![p.machine,p.id]).map_err(|e| Error::Internal(e.into()))?;
        tx.commit().map_err(|e| Error::Internal(e.into()))
    }

    pub fn proposal_metadata(&self, id: &str) -> Result<Option<(String, String)>> {
        self.conn
            .query_row(
                "SELECT origin,scope_json FROM mandate_proposal_metadata WHERE proposal_id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| Error::Internal(e.into()))
    }

    /// Replaces a PENDING proposal's recorded scope, only while it still reads
    /// `from` (compare-and-set). Whether it was replaced.
    pub fn refresh_proposal_scope(&self, id: &str, from: &str, to: &str) -> Result<bool> {
        let n = self
            .conn
            .execute(
                "UPDATE mandate_proposal_metadata SET scope_json=?3 WHERE proposal_id=?1 \
                 AND scope_json=?2 AND EXISTS (SELECT 1 FROM mandate_proposals \
                 WHERE id=?1 AND status='pending')",
                params![id, from, to],
            )
            .map_err(|e| Error::Internal(e.into()))?;
        Ok(n == 1)
    }

    pub fn activating_proposals(&self) -> Result<Vec<MandateProposal>> {
        let mut stmt=self.conn.prepare("SELECT id,machine,mandate_toml,diff_json,created_unix,expires_unix,status FROM mandate_proposals WHERE status='activating' ORDER BY created_unix,id").map_err(|e|Error::Internal(e.into()))?;
        stmt.query_map([], proposal_from_row)
            .map_err(|e| Error::Internal(e.into()))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Internal(e.into()))
    }

    pub fn proposal_activation(
        &self,
        id: &str,
    ) -> Result<Option<(Option<String>, String, String)>> {
        self.conn.query_row("SELECT before_toml,after_toml,terminal_status FROM mandate_activation_journal WHERE proposal_id=?1", [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(|e| Error::Internal(e.into()))
    }

    pub fn proposal_activation_target(&self, id: &str) -> Result<String> {
        self.conn
            .query_row(
                "SELECT target_path FROM mandate_activation_journal WHERE proposal_id=?1",
                [id],
                |r| r.get(0),
            )
            .map_err(|e| Error::Internal(e.into()))
    }

    pub fn proposal_activation_review(&self, id: &str) -> Result<String> {
        self.conn
            .query_row(
                "SELECT proposal_toml FROM mandate_activation_journal WHERE proposal_id=?1",
                [id],
                |r| r.get(0),
            )
            .map_err(|e| Error::Internal(e.into()))
    }

    /// Record the verified, stamped artifact BEFORE the registry can change.
    pub fn begin_proposal_activation(
        &self,
        p: &MandateProposal,
        before: Option<&str>,
        after: &str,
        terminal: &str,
        now: i64,
        target_path: &str,
    ) -> Result<()> {
        if !matches!(terminal, "activated" | "approved") {
            return Err(Error::Config("invalid activation terminal state".into()));
        }
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| Error::Internal(e.into()))?;
        let inflight: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM mandate_proposals WHERE status='activating'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| Error::Internal(e.into()))?;
        if inflight != 0 {
            return Err(Error::Config(
                "another mandate activation requires recovery".into(),
            ));
        }
        let changed = tx.execute("UPDATE mandate_proposals SET status='activating' WHERE id=?1 AND machine=?2 AND mandate_toml=?3 AND status='pending' AND expires_unix>=?4", params![p.id,p.machine,p.mandate_toml,now]).map_err(|e| Error::Internal(e.into()))?;
        if changed != 1 {
            return Err(Error::Config("proposal is no longer pending".into()));
        }
        tx.execute("INSERT INTO mandate_activation_journal (proposal_id,before_toml,after_toml,terminal_status,target_path,proposal_toml) VALUES (?1,?2,?3,?4,?5,?6)", params![p.id,before,after,terminal,target_path,p.mandate_toml]).map_err(|e| Error::Internal(e.into()))?;
        tx.commit().map_err(|e| Error::Internal(e.into()))
    }

    /// The caller has compared exact registry bytes with the journal. A retry
    /// can finish a committed write, or return an untouched intent to pending.
    pub fn resolve_proposal_activation(&self, id: &str, committed: bool) -> Result<()> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| Error::Internal(e.into()))?;
        let terminal: String = tx
            .query_row(
                "SELECT terminal_status FROM mandate_activation_journal WHERE proposal_id=?1",
                [id],
                |r| r.get(0),
            )
            .map_err(|e| Error::Internal(e.into()))?;
        let state = if committed {
            terminal.as_str()
        } else {
            "pending"
        };
        let n = tx
            .execute(
                "UPDATE mandate_proposals SET status=?2 WHERE id=?1 AND status='activating' AND mandate_toml=(SELECT proposal_toml FROM mandate_activation_journal WHERE proposal_id=?1)",
                params![id, state],
            )
            .map_err(|e| Error::Internal(e.into()))?;
        if n != 1 {
            return Err(Error::Config("activation journal state changed".into()));
        }
        if !committed {
            tx.execute(
                "DELETE FROM mandate_activation_journal WHERE proposal_id=?1",
                [id],
            )
            .map_err(|e| Error::Internal(e.into()))?;
        } else {
            // The history row and terminal proposal commit together. A crash
            // after file replacement cannot lose the mandate activity event.
            let (machine,after):(String,String)=tx.query_row("SELECT p.machine,j.after_toml FROM mandate_proposals p JOIN mandate_activation_journal j ON j.proposal_id=p.id WHERE p.id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|e|Error::Internal(e.into()))?;
            let doc: Option<toml::Value> = toml::from_str(&after).ok();
            let scope: Option<String> = tx
                .query_row(
                    "SELECT scope_json FROM mandate_proposal_metadata WHERE proposal_id=?1",
                    [id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| Error::Internal(e.into()))?;
            let scopes: serde_json::Value = scope
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(|e| Error::Internal(e.into()))?
                .unwrap_or(serde_json::Value::Null);
            let names: Vec<String> = if machine == "*global*" {
                doc.as_ref()
                    .and_then(|d| d.get("mandate"))
                    .and_then(|d| d.get("safes"))
                    .and_then(toml::Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(toml::Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                vec![machine]
            };
            for name in names {
                let identity = scopes
                    .as_array()
                    .and_then(|a| a.iter().find(|v| v["safe"] == name));
                let payload = serde_json::json!({"schema":if terminal=="activated"{"g1"}else{"per_chain"},"proposal_id":id,"mandate":doc,"source":"activation_journal","activity_chain":identity.and_then(|v|v.get("chain")),"activity_safe_address":identity.and_then(|v|v.get("safe_address"))});
                tx.execute("INSERT OR IGNORE INTO events (machine,block,tx_hash,log_index,kind,initiator,payload_json,ts_unix) VALUES (?1,0,?2,0,'MandateActivated','human',?3,?4)",params![name,format!("mandate:MandateActivated:{id}"),payload.to_string(),chrono::Utc::now().timestamp()]).map_err(|e|Error::Internal(e.into()))?;
            }
        }
        tx.commit().map_err(|e| Error::Internal(e.into()))
    }

    pub fn conflict_proposal_activation(&self, id: &str) -> Result<()> {
        self.conn.execute("UPDATE mandate_proposals SET status='activation_conflict' WHERE id=?1 AND status='activating'",[id]).map_err(|e|Error::Internal(e.into()))?;
        Ok(())
    }

    pub fn get_proposal(&self, id: &str) -> Result<Option<MandateProposal>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, machine, mandate_toml, diff_json, created_unix, expires_unix, status \
                 FROM mandate_proposals WHERE id = ?1",
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("prepare proposal: {}", e))
                ))
            })?;
        stmt.query_row(params![id], proposal_from_row)
            .optional()
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query proposal: {}", e))
                ))
            })
    }

    pub fn list_proposals(&self, now_unix: i64) -> Result<Vec<MandateProposal>> {
        self.conn
            .execute(
                "UPDATE mandate_proposals SET status = 'expired' WHERE status = 'pending' AND expires_unix < ?1",
                params![now_unix],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("expire proposals: {}", e)))))?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, machine, mandate_toml, diff_json, created_unix, expires_unix, status \
                 FROM mandate_proposals WHERE status = 'pending' ORDER BY created_unix ASC",
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("prepare list proposals: {}", e))
                ))
            })?;
        let rows = stmt.query_map([], proposal_from_row).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("query proposals: {}", e))
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("row: {}", e))
                ))
            })?);
        }
        Ok(out)
    }

    /// Activated documents, plus EVERY verified activation intent still in
    /// the journal, whatever its file shows. NOT evidence that those
    /// proposals activated: the setup approval reads a non-empty answer as
    /// "maybe governed" while an activation is unresolved. The startup
    /// version-floor reconciliation does NOT use this: it uses
    /// `owner::proposal_records::floor_bodies`, which leaves out an intent
    /// whose target shows it was never written.
    ///
    /// The record of what has actually governed, kept for the version floor.
    /// `reset_index` does not touch this table — it clears positions,
    /// checkpoints and snapshots, all of which rebuild from chain, and none of
    /// which this is.
    pub fn activated_proposal_bodies(&self, machine: &str) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT mandate_toml FROM mandate_proposals \
                 WHERE machine = ?1 AND status = 'activated' \
                 UNION SELECT j.after_toml FROM mandate_activation_journal j \
                 JOIN mandate_proposals p ON p.id=j.proposal_id \
                 WHERE p.machine=?1 AND p.status IN ('activating','activation_conflict')",
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("prepare activated proposals: {}", e))
                ))
            })?;
        let rows = stmt
            .query_map(params![machine], |row| row.get::<_, String>(0))
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query activated proposals: {}", e))
                ))
            })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("row: {}", e))
                ))
            })?);
        }
        Ok(out)
    }

    /// The documents of proposals that COMMITTED
    /// (`status = 'activated'`) for `machine`. No uncertain intent.
    pub fn committed_proposal_bodies(&self, machine: &str) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT mandate_toml FROM mandate_proposals \
                 WHERE machine = ?1 AND status = 'activated'",
            )
            .map_err(|e| Error::Internal(e.into()))?;
        stmt.query_map(params![machine], |row| row.get::<_, String>(0))
            .map_err(|e| Error::Internal(e.into()))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Internal(e.into()))
    }

    /// The journal's unresolved activation intents for
    /// `machine` (`activating` or `activation_conflict`), with the bytes and
    /// the target each one recorded, so a caller can tell an intent the
    /// retry will roll back from one whose write may have landed.
    pub fn unresolved_activations(&self, machine: &str) -> Result<Vec<UnresolvedActivation>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT p.status, j.before_toml, j.after_toml, j.target_path \
                 FROM mandate_activation_journal j \
                 JOIN mandate_proposals p ON p.id = j.proposal_id \
                 WHERE p.machine = ?1 AND p.status IN ('activating','activation_conflict')",
            )
            .map_err(|e| Error::Internal(e.into()))?;
        stmt.query_map(params![machine], |r| {
            Ok(UnresolvedActivation {
                status: r.get(0)?,
                before: r.get(1)?,
                after: r.get(2)?,
                target: r.get(3)?,
            })
        })
        .map_err(|e| Error::Internal(e.into()))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| Error::Internal(e.into()))
    }

    /// Reject only a still-pending, unexpired proposal. Return its actual
    /// terminal state so retries cannot overwrite approval or invent an ID.
    pub fn reject_proposal(&self, id: &str, now_unix: i64) -> Result<Option<String>> {
        self.conn.execute(
            "UPDATE mandate_proposals SET status = CASE WHEN expires_unix < ?2 THEN 'expired' ELSE 'rejected' END WHERE id = ?1 AND status = 'pending'",
            params![id, now_unix],
        ).map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("reject proposal: {}", e)))))?;
        Ok(self.get_proposal(id)?.map(|p| p.status))
    }

    /// Remove a proposal drafted in the same call
    /// that then refused, so "Nothing was changed" holds. Only a still
    /// pending proposal is removed; `Ok(false)` when there was none.
    pub fn withdraw_pending_proposal(&self, id: &str) -> Result<bool> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| Error::Internal(e.into()))?;
        // The metadata row refers to the proposal: removed first, and only
        // for a proposal still pending.
        tx.execute(
            "DELETE FROM mandate_proposal_metadata WHERE proposal_id = ?1 \
             AND EXISTS (SELECT 1 FROM mandate_proposals WHERE id = ?1 AND status = 'pending')",
            params![id],
        )
        .map_err(|e| Error::Internal(e.into()))?;
        let removed = tx
            .execute(
                "DELETE FROM mandate_proposals WHERE id = ?1 AND status = 'pending'",
                params![id],
            )
            .map_err(|e| Error::Internal(e.into()))?;
        tx.commit().map_err(|e| Error::Internal(e.into()))?;
        Ok(removed == 1)
    }

    pub fn set_proposal_status(&self, id: &str, status: &str) -> Result<()> {
        self.conn
            .execute(
                "UPDATE mandate_proposals SET status = ?2 WHERE id = ?1",
                params![id, status],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("set proposal status: {}", e))
                ))
            })?;
        Ok(())
    }

    pub fn upsert_interface(&self, row: &InterfaceRow) -> Result<()> {
        self.own_history(&row.machine)?;
        self.conn
            .execute(
                "INSERT INTO interface_detection (machine, chain, module, mode_selector, cooldown_selector_available, detected_unix) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(machine) DO UPDATE SET chain = ?2, module = ?3, mode_selector = ?4, cooldown_selector_available = ?5, detected_unix = ?6",
                params![
                    row.machine,
                    row.chain,
                    row.module,
                    row.mode_selector,
                    row.cooldown_selector_available as i64,
                    row.detected_unix
                ],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("upsert interface: {}", e)))))?;
        Ok(())
    }

    /// Live set of oracle-feed-registered tokens for a machine, replayed from
    /// the synced FeedRouteRegistered / FeedRouteCleared events (the on-chain
    /// mapping is private — events are the only enumeration path). Addresses
    /// are lowercase 0x strings as stored in payloads.
    pub fn feed_registered_tokens(&self, machine: &str) -> Result<Vec<String>> {
        self.own_history(machine)?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT kind, payload_json FROM events                  WHERE machine = ?1 AND kind IN ('FeedRouteRegistered', 'FeedRouteCleared')                  ORDER BY block ASC, log_index ASC",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare feed tokens: {}", e)))))?;
        let rows = stmt
            .query_map(params![machine], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query feed tokens: {}", e))
                ))
            })?;
        let mut live = std::collections::BTreeSet::new();
        for r in rows {
            let (kind, payload) = r.map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("feed token row: {}", e))
                ))
            })?;
            let Some(token) = serde_json::from_str::<serde_json::Value>(&payload)
                .ok()
                .and_then(|v| v["token"].as_str().map(|t| t.to_lowercase()))
            else {
                continue;
            };
            match kind.as_str() {
                "FeedRouteRegistered" => {
                    live.insert(token);
                }
                _ => {
                    live.remove(&token);
                }
            }
        }
        Ok(live.into_iter().collect())
    }

    pub fn get_token_meta(
        &self,
        chain: &str,
        address: &str,
    ) -> Result<Option<(Option<String>, Option<u8>)>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT symbol, decimals FROM token_metadata WHERE chain = ?1 AND address = ?2",
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("prepare token meta: {}", e))
                ))
            })?;
        stmt.query_row(params![chain, address.to_lowercase()], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<i64>>(1)?.map(|d| d as u8),
            ))
        })
        .optional()
        .map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("query token meta: {}", e))
            ))
        })
    }

    pub fn put_token_meta(
        &self,
        chain: &str,
        address: &str,
        symbol: Option<&str>,
        decimals: Option<u8>,
    ) -> Result<()> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO token_metadata (chain, address, symbol, decimals) VALUES (?1, ?2, ?3, ?4)",
                params![chain, address.to_lowercase(), symbol, decimals.map(|d| d as i64)],
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("put token meta: {}", e)))))?;
        Ok(())
    }

    /// Durable runtime flag. `None` = never set at runtime.
    pub fn get_flag(&self, key: &str) -> Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT value FROM runtime_flags WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("get_flag: {}", e))
                ))
            })
    }

    pub fn set_flag(&self, key: &str, value: &str) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO runtime_flags (key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("set_flag: {}", e))
                ))
            })?;
        Ok(())
    }

    /// Remove a runtime flag, so the config value applies again.
    pub fn clear_flag(&self, key: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM runtime_flags WHERE key = ?1", params![key])
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("clear_flag: {}", e))
                ))
            })?;
        Ok(())
    }

    /// Effective soft execution pause: the runtime override wins when it has
    /// been set (persisted, survives restart), otherwise the config boot
    /// default. `config_default` is `mcp.execution_paused`.
    pub fn execution_paused(&self, config_default: bool) -> Result<bool> {
        Ok(match self.get_flag("execution_paused")? {
            Some(v) => v == "true",
            None => config_default,
        })
    }

    /// Interface-detection cache read that SELF-INVALIDATES on module change
    /// (after a module migration the cache would report the OLD module,
    /// because rows are keyed by machine only).
    /// A row whose module differs from the machine's CURRENT module is
    /// deleted and treated as absent — the next detection repopulates it.
    pub fn get_interface_for_module(
        &self,
        machine: &str,
        current_module_hex: &str,
    ) -> Result<Option<InterfaceRow>> {
        match self.get_interface(machine)? {
            Some(row) if !row.module.eq_ignore_ascii_case(current_module_hex) => {
                self.delete_interface(machine)?;
                Ok(None)
            }
            other => Ok(other),
        }
    }

    pub fn delete_interface(&self, machine: &str) -> Result<()> {
        self.conn
            .execute(
                "DELETE FROM interface_detection WHERE machine = ?1",
                params![machine],
            )
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("delete interface: {}", e))
                ))
            })?;
        Ok(())
    }

    pub fn get_interface(&self, machine: &str) -> Result<Option<InterfaceRow>> {
        self.own_history(machine)?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT machine, chain, module, mode_selector, cooldown_selector_available, detected_unix \
                 FROM interface_detection WHERE machine = ?1",
            )
            .map_err(|e| Error::Internal(eyre::eyre!("{}", crate::redact::scrub(&format!("prepare iface: {}", e)))))?;
        stmt.query_row(params![machine], |row| {
            Ok(InterfaceRow {
                machine: row.get(0)?,
                chain: row.get(1)?,
                module: row.get(2)?,
                mode_selector: row.get(3)?,
                cooldown_selector_available: row.get::<_, i64>(4)? != 0,
                detected_unix: row.get(5)?,
            })
        })
        .optional()
        .map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("query iface: {}", e))
            ))
        })
    }

    pub fn checkpoint(&self, machine: &str) -> Result<Option<u64>> {
        self.own_history(machine)?;
        let mut stmt = self
            .conn
            .prepare("SELECT last_block FROM checkpoints WHERE machine = ?1")
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("prepare checkpoint: {}", e))
                ))
            })?;
        let v: Option<i64> = stmt
            .query_row(params![machine], |row| row.get(0))
            .optional()
            .map_err(|e| {
                Error::Internal(eyre::eyre!(
                    "{}",
                    crate::redact::scrub(&format!("query checkpoint: {}", e))
                ))
            })?;
        Ok(v.map(|x| x as u64))
    }
}

fn event_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EventRow> {
    Ok(EventRow {
        machine: row.get(0)?,
        block: row.get::<_, i64>(1)? as u64,
        tx_hash: row.get(2)?,
        log_index: row.get::<_, i64>(3)? as u64,
        kind: row.get(4)?,
        initiator: row.get(5)?,
        payload_json: row.get(6)?,
        ts_unix: row.get(7)?,
    })
}

fn pending_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PendingConfirmation> {
    Ok(PendingConfirmation {
        id: row.get(0)?,
        machine: row.get(1)?,
        call_spec_json: row.get(2)?,
        summary_json: row.get(3)?,
        sim_json: row.get(4)?,
        reason: row.get(5)?,
        initiator: row.get(6)?,
        created_unix: row.get(7)?,
        expires_unix: row.get(8)?,
        status: row.get(9)?,
        result_json: row.get(10)?,
        mode: row.get(11)?,
        resolve_after: row.get(12)?,
        target: row.get(13)?,
    })
}

fn proposal_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MandateProposal> {
    Ok(MandateProposal {
        id: row.get(0)?,
        machine: row.get(1)?,
        mandate_toml: row.get(2)?,
        diff_json: row.get(3)?,
        created_unix: row.get(4)?,
        expires_unix: row.get(5)?,
        status: row.get(6)?,
    })
}

fn snapshot_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SnapshotRow> {
    Ok(SnapshotRow {
        machine: row.get(0)?,
        block: row.get::<_, i64>(1)? as u64,
        ts_unix: row.get(2)?,
        nav: row.get(3)?,
        nav_currency: row.get(4)?,
        positions_json: row.get(5)?,
        balances_json: row.get(6)?,
        guardrails_json: row.get(7)?,
        warnings_json: row.get(8)?,
        nav_decimals: row.get::<_, Option<i64>>(9)?.map(|d| d as u8),
    })
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS positions (
    machine        TEXT NOT NULL,
    position_id    TEXT NOT NULL,
    last_value     TEXT NOT NULL,
    last_block     INTEGER NOT NULL,
    last_seen_unix INTEGER NOT NULL,
    PRIMARY KEY (machine, position_id)
);

CREATE INDEX IF NOT EXISTS idx_positions_block ON positions(last_block);

CREATE TABLE IF NOT EXISTS checkpoints (
    machine    TEXT PRIMARY KEY,
    last_block INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS snapshots (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    machine         TEXT NOT NULL,
    block           INTEGER NOT NULL,
    ts_unix         INTEGER NOT NULL,
    nav             TEXT NOT NULL,
    nav_currency    TEXT NOT NULL,
    positions_json  TEXT NOT NULL,
    balances_json   TEXT NOT NULL,
    guardrails_json TEXT NOT NULL,
    warnings_json   TEXT NOT NULL,
    nav_decimals    INTEGER
);

CREATE INDEX IF NOT EXISTS idx_snapshots_machine_ts ON snapshots(machine, ts_unix);

CREATE TABLE IF NOT EXISTS core_points (
    machine         TEXT NOT NULL,
    ts_unix         INTEGER NOT NULL,
    usd             TEXT,
    partial         INTEGER NOT NULL,
    spot_is_all     INTEGER,
    PRIMARY KEY (machine, ts_unix)
);

CREATE TABLE IF NOT EXISTS executions (
    idempotency_key     TEXT PRIMARY KEY,
    machine             TEXT NOT NULL,
    initiator           TEXT NOT NULL,
    sim_receipt_id      TEXT NOT NULL,
    tx_hash             TEXT,
    status              TEXT NOT NULL,
    gas_used            INTEGER,
    block               INTEGER,
    decoded_events_json TEXT NOT NULL,
    result_json         TEXT NOT NULL,
    ts_unix             INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_executions_tx ON executions(tx_hash);

CREATE TABLE IF NOT EXISTS events (
    machine      TEXT NOT NULL,
    block        INTEGER NOT NULL,
    tx_hash      TEXT NOT NULL,
    log_index    INTEGER NOT NULL,
    kind         TEXT NOT NULL,
    initiator    TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    ts_unix      INTEGER,
    PRIMARY KEY (machine, tx_hash, log_index)
);
CREATE INDEX IF NOT EXISTS idx_events_machine_block ON events(machine, block);
CREATE INDEX IF NOT EXISTS idx_events_machine_kind ON events(machine, kind);

CREATE TABLE IF NOT EXISTS policy_spend (
    machine      TEXT NOT NULL,
    ts_unix      INTEGER NOT NULL,
    kind         TEXT NOT NULL,
    notional_raw TEXT NOT NULL,
    ref_id       TEXT NOT NULL,
    recipient    TEXT
);
CREATE INDEX IF NOT EXISTS idx_policy_spend ON policy_spend(machine, ts_unix);

-- Held before broadcast under the cross-process policy gate. An uncertain
-- outcome retains its reservation until exact reconciliation; it is included
-- in both spend and cadence reads, without double-counting execution rows.
CREATE TABLE IF NOT EXISTS policy_reservations (
    machine TEXT NOT NULL,
    ref_id TEXT NOT NULL,
    ts_unix INTEGER NOT NULL,
    kind TEXT NOT NULL,
    notional_raw TEXT NOT NULL,
    recipient TEXT,
    PRIMARY KEY (machine, ref_id)
);

CREATE TABLE IF NOT EXISTS pending_confirmations (
    id             TEXT PRIMARY KEY,
    machine        TEXT NOT NULL,
    call_spec_json TEXT NOT NULL,
    summary_json   TEXT NOT NULL,
    sim_json       TEXT NOT NULL,
    reason         TEXT NOT NULL,
    initiator      TEXT NOT NULL,
    created_unix   INTEGER NOT NULL,
    expires_unix   INTEGER NOT NULL,
    status         TEXT NOT NULL,
    result_json    TEXT,
    mode           TEXT NOT NULL DEFAULT 'explicit_approval',
    resolve_after  INTEGER
);

CREATE TABLE IF NOT EXISTS mandate_proposals (
    id            TEXT PRIMARY KEY,
    machine       TEXT NOT NULL,
    mandate_toml  TEXT NOT NULL,
    diff_json     TEXT NOT NULL,
    created_unix  INTEGER NOT NULL,
    expires_unix  INTEGER NOT NULL,
    status        TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS mandate_proposal_metadata (
    proposal_id TEXT PRIMARY KEY REFERENCES mandate_proposals(id),
    origin TEXT NOT NULL,
    scope_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS mandate_activation_journal (
    proposal_id TEXT PRIMARY KEY REFERENCES mandate_proposals(id),
    before_toml TEXT,
    after_toml TEXT NOT NULL,
    terminal_status TEXT NOT NULL,
    target_path TEXT NOT NULL,
    proposal_toml TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS bleed_observations (
    machine              TEXT NOT NULL,
    ts_unix              INTEGER NOT NULL,
    ref_id               TEXT NOT NULL,
    kind                 TEXT NOT NULL,
    realized_loss_raw    TEXT NOT NULL,
    max_allowed_loss_raw TEXT NOT NULL,
    detail_json          TEXT NOT NULL DEFAULT '{}',
    PRIMARY KEY (machine, ref_id)
);

CREATE TABLE IF NOT EXISTS breaker_trips (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    machine       TEXT NOT NULL,
    tripped_unix  INTEGER NOT NULL,
    reason        TEXT NOT NULL,
    evidence_json TEXT NOT NULL DEFAULT '{}',
    escalated     INTEGER NOT NULL DEFAULT 0,
    cleared_unix  INTEGER,
    cleared_by    TEXT
);

CREATE TABLE IF NOT EXISTS token_metadata (
    chain    TEXT NOT NULL,
    address  TEXT NOT NULL,
    symbol   TEXT,
    decimals INTEGER,
    PRIMARY KEY (chain, address)
);

CREATE TABLE IF NOT EXISTS interface_detection (
    machine                     TEXT PRIMARY KEY,
    chain                       TEXT NOT NULL,
    module                      TEXT NOT NULL,
    mode_selector               TEXT NOT NULL,
    cooldown_selector_available INTEGER NOT NULL,
    detected_unix               INTEGER NOT NULL
);

-- Durable runtime flags (finding #54): a small kv for state that must
-- survive a restart without a config edit — e.g. the soft execution pause.
CREATE TABLE IF NOT EXISTS runtime_flags (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- Reliability spine: durable ledger of every ATTEMPTED operation + its terminal
-- status (never-silent-failure), and the generic pending-op store the
-- reconcile-on-restart pass specializes. See OperationRow.
CREATE TABLE IF NOT EXISTS operations (
    id            TEXT PRIMARY KEY,
    machine       TEXT NOT NULL,
    kind          TEXT NOT NULL,
    status        TEXT NOT NULL,
    reason_code   TEXT,
    reason        TEXT,
    remediation   TEXT,
    tx_hash       TEXT,
    detail_json   TEXT NOT NULL,
    created_unix  INTEGER NOT NULL,
    updated_unix  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_operations_status ON operations(status, updated_unix);

-- #57: append-only history of every attempt under one operation id. The
-- operations row shows the worst unresolved state; this shows how it got there.
CREATE TABLE IF NOT EXISTS operation_attempts (
    op_id       TEXT NOT NULL,
    ts_unix     INTEGER NOT NULL,
    status      TEXT NOT NULL,
    reason_code TEXT,
    reason      TEXT
);
CREATE INDEX IF NOT EXISTS idx_operation_attempts ON operation_attempts(op_id, ts_unix);

-- #24 / D10: finalized-head evidence that a bridge send never reached its
-- source chain. `closed_unix` set = the row was closed `not_on_chain` and is
-- watched; the row is deleted when the send is seen on the network.
-- New in 0.1.1 (v0.1.0 never created it), so every column is here and no
-- migration adds one: how a close settled the budget (a reopen restores
-- exactly that), the watch list's re-check backoff, and the sweep's own
-- sighting of a send, kept for good.
CREATE TABLE IF NOT EXISTS bridge_absence (
    op_id             TEXT PRIMARY KEY,
    first_finalized   INTEGER NOT NULL,
    first_unix        INTEGER NOT NULL,
    closed_unix       INTEGER,
    settlement_json   TEXT,
    last_checked_unix INTEGER,
    checks            INTEGER NOT NULL DEFAULT 0,
    seen_unix         INTEGER,
    seen_block        INTEGER
);
"#;

/// The saved send slot (`broadcast_probe`) is the only record of which slot
/// a possibly-live send holds; the cancel and the absence rule both need it.
/// An outcome recorded while the send may still be live (a resolvable status)
/// keeps the slot from the previous detail when the new detail does not carry
/// one. A settled outcome carries only what it is given.
fn keep_slot_marker(previous: Option<&str>, status: &str, detail: &str) -> String {
    // A send nobody could settle (`manual_check_required`) may still be
    // live and is cancel-eligible, so it keeps its slot too.
    if !crate::reliability::is_resolvable(status)
        && status != crate::reliability::status::MANUAL_CHECK_REQUIRED
    {
        return detail.to_string();
    }
    let Some(previous) = previous.and_then(|p| serde_json::from_str::<serde_json::Value>(p).ok())
    else {
        return detail.to_string();
    };
    let Ok(serde_json::Value::Object(mut map)) = serde_json::from_str(detail) else {
        return detail.to_string();
    };
    // A cancel that is out competes with the send until one of them is final, so its hashes stay
    // as long as the slot does.
    let mut kept = false;
    if let Some(slot) = previous.get("broadcast_probe")
        && !map.contains_key("broadcast_probe")
    {
        map.insert("broadcast_probe".into(), slot.clone());
        kept = true;
    }
    // By hash: whoever read the row before the newest cancel doesn't take it off again.
    if let Some(before) = previous.get("cancel_attempts").and_then(|v| v.as_array()) {
        let new = map
            .entry("cancel_attempts")
            .or_insert_with(|| serde_json::json!([]));
        if let Some(new) = new.as_array_mut() {
            for (at, attempt) in before.iter().enumerate() {
                if !new.iter().any(|a| a["tx_hash"] == attempt["tx_hash"]) {
                    new.insert(at.min(new.len()), attempt.clone());
                    kept = true;
                }
            }
        }
    }
    if kept {
        serde_json::Value::Object(map).to_string()
    } else {
        detail.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(machine: &str, ts: i64, block: u64, nav: &str) -> SnapshotRow {
        SnapshotRow {
            machine: machine.into(),
            block,
            ts_unix: ts,
            nav: nav.into(),
            nav_currency: "USDC".into(),
            positions_json: "[]".into(),
            balances_json: "[]".into(),
            guardrails_json: "{}".into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        }
    }

    fn open_temp() -> (tempfile::TempDir, IndexerStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = IndexerStore::open(&dir.path().join("t.db")).unwrap();
        (dir, store)
    }

    fn exec(key: &str, machine: &str, ts: i64, policy: Option<&str>) -> ExecutionRow {
        ExecutionRow {
            idempotency_key: key.into(),
            machine: machine.into(),
            initiator: "agent".into(),
            sim_receipt_id: format!("sim-{key}"),
            tx_hash: Some(format!("0x{key}")),
            status: "success".into(),
            gas_used: Some(21_000),
            block: Some(1),
            decoded_events_json: "[]".into(),
            result_json: "{}".into(),
            ts_unix: ts,
            policy_json: policy.map(String::from),
        }
    }

    #[test]
    fn activity_pages_preserve_equal_timestamps_and_scope() {
        let (_d, store) = open_temp();
        for key in ["a", "b", "c"] {
            store.insert_execution(&exec(key, "m1", 100, None)).unwrap();
        }
        store
            .insert_execution(&exec("other", "m2", 100, None))
            .unwrap();
        let first = store.executions_page(Some("m1"), 0, None, 2).unwrap();
        assert_eq!(
            first
                .iter()
                .map(|r| r.idempotency_key.as_str())
                .collect::<Vec<_>>(),
            vec!["c", "b"]
        );
        let second = store
            .executions_page(Some("m1"), 0, Some((100, "b")), 2)
            .unwrap();
        assert_eq!(
            second
                .iter()
                .map(|r| r.idempotency_key.as_str())
                .collect::<Vec<_>>(),
            vec!["a"]
        );
        assert!(
            store
                .executions_page(Some("m1"), 101, None, 2)
                .unwrap()
                .is_empty()
        );
        for key in ["a", "b", "c"] {
            store.record_operation(&op(key, "executed", None)).unwrap();
        }
        let first = store
            .operations_page(OperationQuery {
                status: Some("executed"),
                limit: 2,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            first.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["c", "b"]
        );
        let second = store
            .operations_page(OperationQuery {
                status: Some("executed"),
                before: Some((100, "b")),
                limit: 2,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            second.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["a"]
        );
        assert!(
            store
                .operations_page(OperationQuery {
                    machine: Some("missing"),
                    limit: 2,
                    ..Default::default()
                })
                .unwrap()
                .is_empty()
        );
    }

    /// The execution ledger read path: newest first, filtered by safe or not,
    /// bounded by since + limit, policy_json carried (None on legacy rows).
    #[test]
    fn executions_lists_newest_first_filtered_and_bounded() {
        let (_d, store) = open_temp();
        store
            .insert_execution(&exec("a", "m1", 100, Some("{\"verdict\":\"allow\"}")))
            .unwrap();
        store.insert_execution(&exec("b", "m2", 200, None)).unwrap();
        store
            .insert_execution(&exec("c", "m1", 300, Some("{\"verdict\":\"allow\"}")))
            .unwrap();

        let all = store.executions(None, 0, 50).unwrap();
        assert_eq!(
            all.iter()
                .map(|e| e.idempotency_key.as_str())
                .collect::<Vec<_>>(),
            ["c", "b", "a"],
            "newest first across safes"
        );
        assert_eq!(all[1].policy_json, None, "a legacy row carries no verdict");
        assert_eq!(all[0].sim_receipt_id, "sim-c");

        let m1 = store.executions(Some("m1"), 0, 50).unwrap();
        assert_eq!(
            m1.iter()
                .map(|e| e.idempotency_key.as_str())
                .collect::<Vec<_>>(),
            ["c", "a"]
        );
        let recent = store.executions(None, 200, 50).unwrap();
        assert_eq!(recent.len(), 2, "since is inclusive");
        let one = store.executions(None, 0, 1).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].idempotency_key, "c");
        assert!(store.executions(Some("nope"), 0, 50).unwrap().is_empty());
    }

    /// The write path's mirror: `list_incomplete_operations` excludes closed
    /// rows, so a human attestation (the reason `executed_attested` is
    /// distinct from `executed`) must be readable by the general read.
    #[test]
    fn a_closed_attested_row_is_still_readable() {
        let (_d, store) = open_temp();
        let attested = |id: &str, status: &str| {
            let mut r = op(id, status, Some("0xabc"));
            r.detail_json = serde_json::json!({
                "attestation": {
                    "finding": "executed",
                    "evidence": "0xabc",
                    "attested_by": "ale",
                    "at_unix": 1_800_000_000,
                    "superseded_status": "manual_check_required",
                }
            })
            .to_string();
            r
        };
        store
            .record_operation(&attested("a1", "executed_attested"))
            .unwrap();
        store
            .record_operation(&op("open-1", "manual_check_required", None))
            .unwrap();

        // The incomplete surface hides it — correct, it is closed.
        let incomplete: Vec<String> = store
            .operations_page(OperationQuery {
                incomplete_only: true,
                limit: 500,
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .map(|o| o.id)
            .collect();
        assert!(
            !incomplete.contains(&"a1".to_string()),
            "a closed row is not incomplete"
        );
        assert!(incomplete.contains(&"open-1".to_string()));

        // …and the general read finds it, with the attestation intact.
        let all = store
            .operations_page(OperationQuery {
                limit: 50,
                ..Default::default()
            })
            .unwrap();
        let found = all
            .iter()
            .find(|o| o.id == "a1")
            .expect("closed row must be readable");
        assert!(
            found.detail_json.contains("attested_by"),
            "the attestation must survive"
        );
        assert!(
            found.detail_json.contains("superseded_status"),
            "what the machine had concluded must survive too — the row stays auditable"
        );

        // Filtering by status works, and the bound is honoured.
        let only = store
            .operations_page(OperationQuery {
                status: Some("executed_attested"),
                limit: 50,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].id, "a1");
        assert_eq!(
            store
                .operations_page(OperationQuery {
                    limit: 1,
                    ..Default::default()
                })
                .unwrap()
                .len(),
            1,
            "limit must bind"
        );
    }

    /// The reconcile work list and the VISIBILITY list must stay different
    /// predicates: "still resolvable" versus "still worth showing". `is_closed`
    /// is deliberately narrower than terminal so `never_broadcast` /
    /// `reverted` / `sim_failed` / `precondition_missing` / `refunded` keep
    /// appearing in `list_incomplete_operations`; reconciling on the
    /// visibility predicate would cost a chain read per terminal-but-visible
    /// row every tick. Pinned in both directions.
    #[test]
    fn reconcile_reads_only_resolvable_rows_never_terminal_visible_ones() {
        let (_d, store) = open_temp();

        // A REALISTIC pending row: it carries the broadcast probe, which is the
        // whole reason it is allowed to be pending.
        let mut going = op("still-going", "pending", None);
        going.detail_json = serde_json::json!({
            "broadcast_probe": {
                "from": "0x28C6c06298d514Db089934071355E5743bf21d60",
                "chain": "base", "nonce": 7, "target": "mainnet",
            }
        })
        .to_string();
        store.record_operation(&going).unwrap();
        // Terminal, but deliberately still SHOWN to the operator.
        let terminal_visible = [
            "never_broadcast",
            "reverted",
            "sim_failed",
            "precondition_missing",
            "rpc_unavailable",
            "refunded",
        ];
        for (i, st) in terminal_visible.iter().enumerate() {
            store
                .record_operation(&op(&format!("done-{i}"), st, Some("0xabc")))
                .unwrap();
        }
        // Closed: neither resolvable nor shown.
        store
            .record_operation(&op("closed-1", "executed", Some("0xdef")))
            .unwrap();
        store
            .record_operation(&op("closed-2", "dev_completed", Some("0xdef")))
            .unwrap();

        // The reconcile work list is ONLY what can still change.
        let work: Vec<String> = store
            .pending_operations()
            .unwrap()
            .into_iter()
            .map(|o| o.id)
            .collect();
        assert_eq!(
            work,
            vec!["still-going".to_string()],
            "reconcile must not re-read terminal rows"
        );

        // The visibility list keeps every terminal-but-informative row.
        let shown: std::collections::BTreeSet<String> = store
            .operations_page(OperationQuery {
                incomplete_only: true,
                limit: 500,
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .map(|o| o.id)
            .collect();
        assert!(shown.contains("still-going"));
        for (i, st) in terminal_visible.iter().enumerate() {
            assert!(
                shown.contains(&format!("done-{i}")),
                "{st} must stay visible"
            );
        }
        assert!(
            !shown.contains("closed-1") && !shown.contains("closed-2"),
            "closed rows are done"
        );

        // And the two lists genuinely differ — if a refactor ever unified
        // them, this is the assertion that fails.
        assert!(
            shown.len() > work.len(),
            "visibility is broader than resolvability by design"
        );

        // Generalised: EVERY row in the work list must be resolvable. For
        // execute/swap that means carrying a broadcast_probe; bridge rows carry
        // their own PendingBridge ledger and their own resolver. A pending row
        // with neither is re-read every tick forever and can never change.
        for r in store.pending_operations().unwrap() {
            let resolvable = match r.kind.as_str() {
                "bridge" => !matches!(
                    crate::bridges::recovery::classify(&r),
                    crate::bridges::recovery::BridgeRow::Unreadable(_)
                ),
                _ => {
                    crate::reliability::parse_broadcast_probe(&r.detail_json).is_some()
                        || r.tx_hash.is_some()
                }
            };
            assert!(
                resolvable,
                "pending row `{}` (kind {}) carries nothing any resolver can act on — it would be \
                 re-read forever and never change; it belongs in the terminal-but-visible class",
                r.id, r.kind
            );
        }
    }

    fn op(id: &str, status: &str, tx: Option<&str>) -> OperationRow {
        OperationRow {
            id: id.into(),
            machine: "demo".into(),
            kind: "execute".into(),
            status: status.into(),
            reason_code: Some("rpc_error".into()),
            reason: Some("429".into()),
            remediation: None,
            tx_hash: tx.map(String::from),
            detail_json: "{}".into(),
            created_unix: 100,
            updated_unix: 100,
        }
    }

    /// Reliability spine: the operations ledger records terminal statuses,
    /// surfaces incomplete ops, upserts by id (reconcile), and counts by status.
    #[test]
    fn operations_ledger_records_surfaces_and_upserts() {
        let (_d, store) = open_temp();

        store
            .record_operation(&op("a", "executed", Some("0xaa")))
            .unwrap();
        store
            .record_operation(&op("b", "rpc_unavailable", None))
            .unwrap();
        store
            .record_operation(&op("c", "pending", Some("0xcc")))
            .unwrap();

        // Incomplete = everything except executed.
        let incomplete = store
            .operations_page(OperationQuery {
                incomplete_only: true,
                limit: 500,
                ..Default::default()
            })
            .unwrap();
        let ids: Vec<_> = incomplete.iter().map(|o| o.id.as_str()).collect();
        assert!(
            ids.contains(&"b") && ids.contains(&"c") && !ids.contains(&"a"),
            "{ids:?}"
        );

        // `since` filters by updated_unix.
        assert_eq!(
            store
                .operations_page(OperationQuery {
                    incomplete_only: true,
                    since: 101,
                    limit: 500,
                    ..Default::default()
                })
                .unwrap()
                .len(),
            0
        );

        // pending_operations = the reconcile work list.
        let pending = store.pending_operations().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, "c");

        // Upsert by id: reconcile resolves the pending op in place (created_unix preserved).
        let mut resolved = op("c", "executed", Some("0xcc"));
        resolved.updated_unix = 200;
        store.record_operation(&resolved).unwrap();
        assert_eq!(store.pending_operations().unwrap().len(), 0);
        let got = store.get_operation("c").unwrap().unwrap();
        assert_eq!(got.status, "executed");
        assert_eq!(
            got.created_unix, 100,
            "created_unix preserved across upsert"
        );
        assert_eq!(got.updated_unix, 200);

        // Status counts for health_check.
        let counts = store.operation_status_counts().unwrap();
        assert_eq!(counts.get("executed"), Some(&2));
        assert_eq!(counts.get("rpc_unavailable"), Some(&1));
    }

    /// The soft execution pause is a durable runtime flag —
    /// the runtime override wins over the config default and survives a
    /// restart (reopen of the same DB file).
    #[test]
    fn execution_pause_flag_overrides_config_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");

        {
            let store = IndexerStore::open(&path).unwrap();
            // No runtime override yet → effective = config default.
            assert!(!store.execution_paused(false).unwrap());
            assert!(store.execution_paused(true).unwrap());
            // Toggle at runtime.
            store.set_flag("execution_paused", "true").unwrap();
            assert!(
                store.execution_paused(false).unwrap(),
                "override wins over config default"
            );
        }
        // Reopen: the override survives (no config edit, no restart flag).
        {
            let store = IndexerStore::open(&path).unwrap();
            assert!(
                store.execution_paused(false).unwrap(),
                "pause persisted across restart"
            );
            store.set_flag("execution_paused", "false").unwrap();
            assert!(
                !store.execution_paused(true).unwrap(),
                "resume override wins over a config-paused default"
            );
        }
    }

    fn feed_event(machine: &str, block: u64, kind: &str, token: &str) -> EventRow {
        EventRow {
            machine: machine.into(),
            block,
            tx_hash: format!("0x{:064x}", block),
            log_index: 0,
            kind: kind.into(),
            initiator: "external".into(),
            payload_json: serde_json::json!({ "token": token }).to_string(),
            ts_unix: Some(block as i64),
        }
    }

    /// Registered − cleared, replayed in block order; re-registration revives.
    #[test]
    fn feed_registered_tokens_replays_events() {
        let (_d, store) = open_temp();
        let a = "0x00000000000000000000000000000000000000aa";
        let b = "0x00000000000000000000000000000000000000bb";
        store
            .insert_event(&feed_event("m", 1, "FeedRouteRegistered", a))
            .unwrap();
        store
            .insert_event(&feed_event("m", 2, "FeedRouteRegistered", b))
            .unwrap();
        store
            .insert_event(&feed_event("m", 3, "FeedRouteCleared", a))
            .unwrap();
        assert_eq!(
            store.feed_registered_tokens("m").unwrap(),
            vec![b.to_string()]
        );

        store
            .insert_event(&feed_event("m", 4, "FeedRouteRegistered", a))
            .unwrap();
        assert_eq!(
            store.feed_registered_tokens("m").unwrap(),
            vec![a.to_string(), b.to_string()]
        );
        // other machines unaffected
        assert!(store.feed_registered_tokens("other").unwrap().is_empty());
    }

    #[test]
    fn token_meta_cache_roundtrip() {
        let (_d, store) = open_temp();
        assert_eq!(store.get_token_meta("mainnet", "0xAB").unwrap(), None);
        store
            .put_token_meta("mainnet", "0xAB", Some("WETH"), Some(18))
            .unwrap();
        assert_eq!(
            store.get_token_meta("mainnet", "0xab").unwrap(), // case-insensitive
            Some((Some("WETH".into()), Some(18)))
        );
    }

    #[test]
    fn latest_snapshot_returns_newest() {
        let (_d, store) = open_temp();
        store.insert_snapshot(&row("m1", 100, 1, "1.00")).unwrap();
        store.insert_snapshot(&row("m1", 200, 2, "2.00")).unwrap();
        store.insert_snapshot(&row("m2", 300, 3, "3.00")).unwrap();
        let latest = store.latest_snapshot("m1").unwrap().unwrap();
        assert_eq!(latest.ts_unix, 200);
        assert_eq!(latest.nav, "2.00");
        assert!(store.latest_snapshot("nope").unwrap().is_none());
    }

    #[test]
    fn snapshots_between_is_inclusive_and_ascending() {
        let (_d, store) = open_temp();
        for (ts, b) in [(100i64, 1u64), (200, 2), (300, 3), (400, 4)] {
            store.insert_snapshot(&row("m1", ts, b, "1.00")).unwrap();
        }
        let rows = store.snapshots_between("m1", 200, 300).unwrap();
        assert_eq!(
            rows.iter().map(|r| r.ts_unix).collect::<Vec<_>>(),
            vec![200, 300]
        );
    }

    /// Cadence is counted across chains: "at most four actions an hour" is a
    /// statement about the portfolio, so the count that meets it is the
    /// portfolio's. A test on ONE safe cannot see this, so this one records
    /// executions on two safes and asserts the fleet and per-safe counters
    /// disagree.
    #[test]
    fn the_fleet_counter_sums_across_safes_and_the_per_safe_one_does_not() {
        let (_dir, s) = open_temp();
        let t = 1_800_000_000;
        s.insert_execution(&exec("a1", "base_safe", t, None))
            .unwrap();
        s.insert_execution(&exec("a2", "base_safe", t + 1, None))
            .unwrap();
        s.insert_execution(&exec("b1", "mainnet_safe", t + 2, None))
            .unwrap();

        assert_eq!(
            s.executions_since_all(t - 1).unwrap(),
            3,
            "the fleet counter must see every safe's executions"
        );
        assert_eq!(s.executions_since("base_safe", t - 1).unwrap(), 2);
        assert_eq!(s.executions_since("mainnet_safe", t - 1).unwrap(), 1);
        assert!(
            s.executions_since_all(t - 1).unwrap()
                > s.executions_since("base_safe", t - 1).unwrap(),
            "if these two ever agree on a multi-safe fleet, the global cap is being enforced \
             per safe and the ceiling is silently N times what was signed"
        );

        // The window still bounds it — a fleet counter that ignored `since`
        // would pass every assertion above and be wrong.
        assert_eq!(s.executions_since_all(t + 2).unwrap(), 1);
    }

    /// A release row mirrors its charge's recipient, so the per-recipient
    /// window (filtered by recipient text) nets the release without a
    /// second join. Older rows have no recipient (NULL after migration).
    #[test]
    fn a_release_mirrors_its_charge_recipient() {
        let (_d, store) = open_temp();
        let r = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045";
        store
            .record_spend(&SpendRow {
                machine: "m1".into(),
                ts_unix: 100,
                kind: "increase".into(),
                notional_raw: "300".into(),
                ref_id: "leaf-1".into(),
                recipient: Some(r.into()),
            })
            .unwrap();
        store
            .record_spend(&SpendRow {
                machine: "m1".into(),
                ts_unix: 110,
                kind: "increase".into(),
                notional_raw: "7".into(),
                ref_id: "plain".into(),
                recipient: None,
            })
            .unwrap();
        assert_eq!(
            store.release_spend("m1", "leaf-1", 120).unwrap().as_deref(),
            Some("300")
        );
        let rows = store.spends_since("m1", 0).unwrap();
        let release = rows.iter().find(|x| x.kind == "release").unwrap();
        assert_eq!(release.ref_id, "leaf-1");
        assert_eq!(release.recipient.as_deref(), Some(r));
        let plain = rows.iter().find(|x| x.ref_id == "plain").unwrap();
        assert!(plain.recipient.is_none());
    }

    #[test]
    fn spend_window_and_execution_count() {
        let (_d, store) = open_temp();
        for (ts, notional) in [(100i64, "10"), (200, "20"), (300, "30")] {
            store
                .record_spend(&SpendRow {
                    machine: "m1".into(),
                    ts_unix: ts,
                    kind: "increase".into(),
                    notional_raw: notional.into(),
                    ref_id: format!("k{}", ts),
                    recipient: None,
                })
                .unwrap();
        }
        // window boundary: ts == since is included
        let rows = store.spends_since("m1", 200).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].notional_raw, "20");
        assert_eq!(store.executions_since("m1", 0).unwrap(), 0);
    }

    /// Claiming a pending confirmation is single-winner. Two approval paths
    /// racing the same row (owner click vs veto poller) must not both reach
    /// the signer.
    #[test]
    fn claiming_a_pending_confirmation_is_single_winner() {
        let (_d, store) = open_temp();
        let p = PendingConfirmation {
            id: "pc_race".into(),
            machine: "m1".into(),
            call_spec_json: "{}".into(),
            summary_json: "{}".into(),
            sim_json: "{}".into(),
            reason: "above threshold".into(),
            initiator: "agent".into(),
            created_unix: 100,
            expires_unix: 10_000,
            status: "pending".into(),
            result_json: None,
            mode: "veto_window".into(),
            resolve_after: Some(150),
            target: "dev".into(),
        };
        store.insert_pending(&p).unwrap();

        // First claim wins and moves the row out of `pending`.
        assert!(
            store.claim_pending("pc_race", 400).unwrap(),
            "first claim must win"
        );
        assert_eq!(
            store.get_pending("pc_race").unwrap().unwrap().status,
            "executing"
        );

        // Every subsequent claim loses — this is what stops the second
        // approval path from executing the same action.
        assert!(
            !store.claim_pending("pc_race", 400).unwrap(),
            "a second claim on an already-claimed row must LOSE"
        );

        // The veto poller no longer sees it as due, either — it left `pending`.
        assert!(
            store.due_veto_reviews(10_000).unwrap().is_empty(),
            "a claimed row must not remain due for the auto-execute sweep"
        );

        // An unknown id claims nothing.
        assert!(!store.claim_pending("nope", 400).unwrap());
    }

    #[test]
    fn pending_confirmation_lifecycle_and_expiry() {
        let (_d, store) = open_temp();
        let p = PendingConfirmation {
            id: "pc_1".into(),
            machine: "m1".into(),
            call_spec_json: "{}".into(),
            summary_json: "{}".into(),
            sim_json: "{}".into(),
            reason: "above per-tx threshold".into(),
            initiator: "agent".into(),
            created_unix: 100,
            expires_unix: 200,
            status: "pending".into(),
            result_json: None,
            mode: "explicit_approval".into(),
            resolve_after: None,

            target: "dev".into(),
        };
        store.insert_pending(&p).unwrap();
        // unexpired at t=150
        assert_eq!(store.list_pending(None, 150).unwrap().len(), 1);
        assert_eq!(store.count_pending_confirmations("m1", 150).unwrap(), 1);
        // reject
        store.set_pending_status("pc_1", "rejected", None).unwrap();
        assert_eq!(store.list_pending(None, 150).unwrap().len(), 0);
        // expiry sweep
        let p2 = PendingConfirmation {
            id: "pc_2".into(),
            created_unix: 100,
            expires_unix: 120,
            ..p.clone()
        };
        store.insert_pending(&p2).unwrap();
        assert_eq!(store.list_pending(None, 150).unwrap().len(), 0);
        assert_eq!(
            store.get_pending("pc_2").unwrap().unwrap().status,
            "expired"
        );
    }

    /// A claimed (`executing`) review whose claimer died is recovered: the
    /// sweep returns stale claims to `pending` (re-claimable) with the
    /// lifecycle event, and leaves fresh claims alone.
    #[test]
    fn a_stranded_executing_claim_is_recovered_not_a_black_hole() {
        let (_d, store) = open_temp();
        let p = PendingConfirmation {
            id: "pc_stranded".into(),
            machine: "m1".into(),
            call_spec_json: "{}".into(),
            summary_json: "{}".into(),
            sim_json: "{}".into(),
            reason: "above per-tx threshold".into(),
            initiator: "agent".into(),
            created_unix: 100,
            expires_unix: 10_000,
            status: "pending".into(),
            result_json: None,
            mode: "explicit_approval".into(),
            resolve_after: None,
            target: "dev".into(),
        };
        store.insert_pending(&p).unwrap();
        assert!(
            store.claim_pending("pc_stranded", 400).unwrap(),
            "first claim wins"
        );
        assert!(!store.claim_pending("pc_stranded", 400).unwrap());
        // A FRESH claim is left alone, however long ago the review was made (created at 100,
        // claimed at 400, cutoff 399): it is being sent, and must not become rejectable.
        assert!(store.sweep_stranded_executing(399, 500).unwrap().is_empty());
        assert_eq!(
            store.get_pending("pc_stranded").unwrap().unwrap().status,
            "executing"
        );
        // A STALE one is recovered to pending — re-claimable.
        let recovered = store.sweep_stranded_executing(400, 500).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(
            store.get_pending("pc_stranded").unwrap().unwrap().status,
            "pending"
        );
        assert!(
            store.claim_pending("pc_stranded", 600).unwrap(),
            "re-claimable"
        );
        // The first claim no longer holds it: its send may not start.
        assert!(!store.renew_claim("pc_stranded", 400, 700).unwrap());
        assert!(!store.release_claim("pc_stranded", 400, 700).unwrap());
        assert!(store.renew_claim("pc_stranded", 600, 700).unwrap());
    }

    /// The stranded sweep asks the ledger: a review whose send is on record takes that send's
    /// status, one that can't be looked up stays claimed, and only an unsent one waits again.
    #[test]
    fn the_stranded_sweep_never_reopens_a_review_that_was_sent() {
        use crate::reliability::status as st;
        let (_d, store) = open_temp();
        let probe = r#"{"broadcast_probe":{"from":"0x1111111111111111111111111111111111111111","chain":"base","nonce":7,"target":"mainnet","unconsumed_since":1}}"#;
        // (operations status, hash, detail, the review's status after)
        let cases = [
            (st::PENDING, Some("0x1"), "{}", "unresolved"),
            (st::RECEIPT_UNCONFIRMED, Some("0x1"), "{}", "unresolved"),
            (st::SEND_UNCONFIRMED, None, "{}", "unresolved"),
            (st::MANUAL_CHECK_REQUIRED, None, "{}", "unresolved"),
            (st::PENDING, None, probe, "unresolved"),
            (st::EXECUTED, Some("0x1"), "{}", "executed"),
            (st::EXECUTED_ATTESTED, None, "{}", "executed"),
            (st::REVERTED, Some("0x1"), "{}", "failed"),
            (st::NOT_ON_CHAIN, Some("0x1"), "{}", "dropped"),
            (st::NOT_EXECUTED_ATTESTED, Some("0x1"), "{}", "dropped"),
            // Never sent.
            (st::NEVER_BROADCAST, None, "{}", "pending"),
            (st::SIM_FAILED, None, "{}", "pending"),
            (st::PENDING, None, "{}", "pending"),
        ];
        let review = |id: &str| PendingConfirmation {
            id: id.into(),
            machine: "m1".into(),
            call_spec_json: "{}".into(),
            summary_json: "{}".into(),
            sim_json: "{}".into(),
            reason: "above threshold".into(),
            initiator: "agent".into(),
            created_unix: 100,
            expires_unix: 100_000,
            status: "pending".into(),
            result_json: None,
            mode: "explicit_approval".into(),
            resolve_after: None,
            target: "mainnet".into(),
        };
        for (n, (status, tx, detail, _)) in cases.iter().enumerate() {
            let id = format!("pc_{n}");
            store.insert_pending(&review(&id)).unwrap();
            assert!(store.claim_pending(&id, 400).unwrap());
            store
                .record_operation(&OperationRow {
                    id,
                    machine: "m1".into(),
                    kind: "execute".into(),
                    status: (*status).into(),
                    reason_code: None,
                    reason: None,
                    remediation: None,
                    tx_hash: tx.map(Into::into),
                    detail_json: (*detail).into(),
                    created_unix: 1,
                    updated_unix: 1,
                })
                .unwrap();
        }
        let changed = store.sweep_stranded_executing(400, 500).unwrap();
        assert_eq!(changed.len(), cases.len());
        for (n, (status, tx, _, after)) in cases.iter().enumerate() {
            let id = format!("pc_{n}");
            let now = store.get_pending(&id).unwrap().unwrap();
            assert_eq!(now.status, *after, "{status} {tx:?}");
            let told = changed.iter().find(|p| p.id == id).unwrap();
            assert_eq!(told.status, *after, "{status} {tx:?}");
            assert_eq!(
                store.object_pending(&id, None).unwrap(),
                *after == "pending",
                "{status} {tx:?}: only an unsent review can be rejected"
            );
        }
        // Unreadable: left as it is, and looked at again once the ledger reads.
        store.insert_pending(&review("pc_dark")).unwrap();
        assert!(store.claim_pending("pc_dark", 400).unwrap());
        store
            .conn
            .execute_batch("ALTER TABLE operations RENAME TO away")
            .unwrap();
        assert!(store.sweep_stranded_executing(400, 500).unwrap().is_empty());
        let status = || store.get_pending("pc_dark").unwrap().unwrap().status;
        assert_eq!(status(), "executing");
        assert!(!store.object_pending("pc_dark", None).unwrap());
        store
            .conn
            .execute_batch("ALTER TABLE away RENAME TO operations")
            .unwrap();
        assert_eq!(store.sweep_stranded_executing(400, 500).unwrap().len(), 1);
        assert_eq!(status(), "pending");
    }

    /// Reject and the send never both win: a Reject accepted before the send stops it, and once an
    /// approval holds the review, Reject is refused.
    #[test]
    fn a_reject_and_a_send_never_both_win() {
        let (_d, store) = open_temp();
        let p = PendingConfirmation {
            id: "pc_reject".into(),
            machine: "m1".into(),
            call_spec_json: "{}".into(),
            summary_json: "{}".into(),
            sim_json: "{}".into(),
            reason: "above threshold".into(),
            initiator: "agent".into(),
            created_unix: 100,
            expires_unix: 100_000,
            status: "pending".into(),
            result_json: None,
            mode: "veto_window".into(),
            resolve_after: Some(150),
            target: "dev".into(),
        };
        store.insert_pending(&p).unwrap();
        let status = || store.get_pending("pc_reject").unwrap().unwrap().status;
        // Held by an approval: Reject changes nothing.
        assert!(store.claim_pending("pc_reject", 9_000).unwrap());
        assert!(!store.object_pending("pc_reject", None).unwrap());
        assert_eq!(status(), "executing");
        // Nothing was sent: given back, due again later and not at once, and rejectable.
        assert!(store.release_claim("pc_reject", 9_000, 9_300).unwrap());
        assert!(store.due_veto_reviews(9_299).unwrap().is_empty());
        assert_eq!(store.due_veto_reviews(9_300).unwrap().len(), 1);
        // A claim swept back and then rejected can't send any more.
        assert!(store.claim_pending("pc_reject", 9_400).unwrap());
        assert_eq!(
            store.sweep_stranded_executing(9_400, 9_500).unwrap().len(),
            1
        );
        assert!(store.object_pending("pc_reject", Some("no")).unwrap());
        assert!(!store.renew_claim("pc_reject", 9_400, 9_600).unwrap());
        assert!(!store.release_claim("pc_reject", 9_400, 9_600).unwrap());
        assert_eq!(status(), "objected");
    }

    /// The position ledger must be 0600 in a non-world-traversable dir.
    /// Stats real modes.
    #[cfg(unix)]
    #[test]
    fn the_position_db_is_0600_in_a_hardened_dir() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("state");
        let path = sub.join("positions.db");
        let store = IndexerStore::open(&path).unwrap();
        // Force a write so WAL sidecars exist, then reopen (sidecars are
        // tightened at the NEXT open once they exist).
        store.set_checkpoint("m", 1).unwrap();
        drop(store);
        let _ = IndexerStore::open(&path).unwrap();
        let fmode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(fmode, 0o600, "positions.db mode {fmode:o}");
        let dmode = std::fs::metadata(&sub).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            dmode & 0o077,
            0,
            "state dir mode {dmode:o} is group/world accessible"
        );
        for side in ["-wal", "-shm"] {
            let f = std::path::PathBuf::from(format!("{}{}", path.display(), side));
            if f.exists() {
                let m = std::fs::metadata(&f).unwrap().permissions().mode() & 0o777;
                assert_eq!(m, 0o600, "{side} sidecar mode {m:o}");
            }
        }
    }

    #[test]
    fn proposal_lifecycle() {
        let (_d, store) = open_temp();
        let p = MandateProposal {
            id: "mp_1".into(),
            machine: "m1".into(),
            mandate_toml: "[mandate]\nversion=1".into(),
            diff_json: "{}".into(),
            created_unix: 100,
            expires_unix: 200,
            status: "pending".into(),
        };
        store.insert_proposal(&p).unwrap();
        assert_eq!(store.list_proposals(150).unwrap().len(), 1);
        store.set_proposal_status("mp_1", "approved").unwrap();
        assert_eq!(store.list_proposals(150).unwrap().len(), 0);
        assert_eq!(
            store.get_proposal("mp_1").unwrap().unwrap().status,
            "approved"
        );
    }

    #[test]
    fn execution_roundtrip_and_pk_conflict() {
        let (_d, store) = open_temp();
        let row = ExecutionRow {
            idempotency_key: "k1".into(),
            machine: "m1".into(),
            initiator: "agent".into(),
            sim_receipt_id: "sim_abc".into(),
            tx_hash: Some("0xdead".into()),
            status: "success".into(),
            gas_used: Some(21000),
            block: Some(42),
            decoded_events_json: "[]".into(),
            result_json: "{}".into(),
            ts_unix: 100,
            policy_json: None,
        };
        assert!(store.get_execution("k1").unwrap().is_none());
        store.insert_execution(&row).unwrap();
        let got = store.get_execution("k1").unwrap().unwrap();
        assert_eq!(got.status, "success");
        assert_eq!(got.gas_used, Some(21000));
        // duplicate idempotency key → PK violation (callers check get_execution first)
        assert!(store.insert_execution(&row).is_err());
        // by-tx lookup for initiator attribution
        assert_eq!(
            store
                .get_execution_by_tx("0xdead")
                .unwrap()
                .unwrap()
                .initiator,
            "agent"
        );
        assert!(store.get_execution_by_tx("0xbeef").unwrap().is_none());
    }

    #[test]
    fn events_insert_or_ignore_and_range() {
        let (_d, store) = open_temp();
        let ev = |block: u64, li: u64| EventRow {
            machine: "m1".into(),
            block,
            tx_hash: format!("0x{:02x}", block),
            log_index: li,
            kind: "PositionManaged".into(),
            initiator: "external".into(),
            payload_json: "{}".into(),
            ts_unix: None,
        };
        assert!(store.insert_event(&ev(10, 0)).unwrap());
        assert!(!store.insert_event(&ev(10, 0)).unwrap()); // idempotent
        assert!(store.insert_event(&ev(10, 1)).unwrap());
        assert!(store.insert_event(&ev(20, 0)).unwrap());
        let rows = store.events_between("m1", 10, 15, 100).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].log_index, 0);
        assert_eq!(rows[1].log_index, 1);
        // u64::MAX upper bound must mean "everything", not overflow to -1.
        let all = store.events_between("m1", 0, u64::MAX, 100).unwrap();
        assert_eq!(all.len(), 3);
    }

    /// A synced `PositionManaged` event, as `event_sync::sync_machine` stores it.
    fn pm(block: u64, li: u64, tx: &str, pid: &str, value: &str, valued: bool) -> EventRow {
        EventRow {
            machine: "m1".into(),
            block,
            tx_hash: tx.into(),
            log_index: li,
            kind: "PositionManaged".into(),
            initiator: "external".into(),
            payload_json: serde_json::json!({
                "with_valuation": valued,
                "with_accounting_checks": valued,
                "position_id": pid,
                "value": value,
                "activity_chain": "base",
            })
            .to_string(),
            ts_unix: None,
        }
    }

    /// Known positions come from the latest valued event per
    /// position — nothing else writes them.
    #[test]
    fn known_positions_are_the_latest_valued_event_per_position() {
        let (_d, store) = open_temp();
        store
            .insert_event(&pm(10, 0, "0x0a", "7", "1000", true))
            .unwrap();
        store
            .insert_event(&pm(20, 3, "0x14", "7", "2500", true))
            .unwrap();
        store
            .insert_event(&pm(15, 1, "0x0f", "9", "400", true))
            .unwrap();
        // An unvalued event carries no value and must not overwrite one.
        store
            .insert_event(&pm(25, 0, "0x19", "7", "0", false))
            .unwrap();
        // Another machine's position is not this machine's.
        let mut other = pm(30, 0, "0x1e", "11", "5", true);
        other.machine = "m2".into();
        store.insert_event(&other).unwrap();

        let rows = store.list_positions("m1").unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        let p7 = rows.iter().find(|r| r.position_id == "7").unwrap();
        assert_eq!(p7.last_value, "2500");
        assert_eq!(p7.last_block, 20);
        assert_eq!(
            p7.last_seen_unix, None,
            "no block time was reported, none is invented"
        );
        let p9 = rows.iter().find(|r| r.position_id == "9").unwrap();
        assert_eq!(p9.last_value, "400");
        assert_eq!(rows[0].position_id, "7", "newest first");
    }

    /// A fully exited position (latest value 0) is not listed.
    #[test]
    fn a_fully_exited_position_is_not_listed() {
        let (_d, store) = open_temp();
        store
            .insert_event(&pm(10, 0, "0x0a", "7", "1000000", true))
            .unwrap();
        store
            .insert_event(&pm(12, 0, "0x0c", "7", "0", true))
            .unwrap();
        assert!(store.list_positions("m1").unwrap().is_empty());
        // Re-entering makes it known again.
        store
            .insert_event(&pm(14, 0, "0x0e", "7", "5", true))
            .unwrap();
        assert_eq!(store.list_positions("m1").unwrap().len(), 1);
    }

    /// The hold swap is one transaction — the unmeasured row
    /// goes only when its replacement is stored; nothing else is touched.
    #[test]
    fn an_unmeasured_row_is_replaced_atomically_or_not_at_all() {
        let (_d, store) = open_temp();
        let row = |r: &str, kind: &str, ts: i64| BleedObsRow {
            machine: "m1".into(),
            ts_unix: ts,
            ref_id: r.into(),
            kind: kind.into(),
            realized_loss_raw: "0".into(),
            max_allowed_loss_raw: "0".into(),
            detail_json: "{}".into(),
        };
        store
            .insert_bleed_observation(&row("held", "unmeasured", 10))
            .unwrap();
        store
            .insert_bleed_observation(&row("done", "increase", 11))
            .unwrap();
        // Not an unmeasured row: refused, nothing changes.
        assert!(
            store
                .replace_unmeasured_observation(&row("done", "decrease", 50))
                .is_err()
        );
        assert!(
            store
                .replace_unmeasured_observation(&row("absent", "increase", 50))
                .is_err()
        );
        let kinds = |s: &IndexerStore| {
            s.bleed_observations_since("m1", 0)
                .unwrap()
                .into_iter()
                .map(|r| (r.ref_id, r.kind, r.ts_unix))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            kinds(&store),
            vec![
                ("held".to_string(), "unmeasured".to_string(), 10),
                ("done".to_string(), "increase".to_string(), 11)
            ]
        );
        store
            .replace_unmeasured_observation(&row("held", "increase", 50))
            .unwrap();
        assert_eq!(
            kinds(&store),
            vec![
                ("done".to_string(), "increase".to_string(), 11),
                ("held".to_string(), "increase".to_string(), 50)
            ]
        );
    }

    /// If the replacement cannot be inserted after the hold was
    /// deleted, the whole swap rolls back and the hold is still there.
    #[test]
    fn a_failed_replacement_insert_keeps_the_hold() {
        let (_d, store) = open_temp();
        let held = BleedObsRow {
            machine: "m1".into(),
            ts_unix: 10,
            ref_id: "0xr".into(),
            kind: "unmeasured".into(),
            realized_loss_raw: "0".into(),
            max_allowed_loss_raw: "0".into(),
            detail_json: r#"{"position_id":"7"}"#.into(),
        };
        store.insert_bleed_observation(&held).unwrap();
        store
            .conn
            .execute_batch(
                "CREATE TEMP TRIGGER boom BEFORE INSERT ON bleed_observations \
                 WHEN NEW.ref_id = '0xr' BEGIN SELECT RAISE(ABORT, 'boom'); END;",
            )
            .unwrap();
        let replacement = BleedObsRow {
            ts_unix: 50,
            kind: "increase".into(),
            realized_loss_raw: "9".into(),
            max_allowed_loss_raw: "100".into(),
            detail_json: "{}".into(),
            ..held.clone()
        };
        assert!(store.replace_unmeasured_observation(&replacement).is_err());
        let fields = |r: &BleedObsRow| {
            (
                r.ts_unix,
                r.ref_id.clone(),
                r.kind.clone(),
                r.realized_loss_raw.clone(),
                r.detail_json.clone(),
            )
        };
        let left: Vec<_> = store
            .bleed_observations_since("m1", 0)
            .unwrap()
            .iter()
            .map(fields)
            .collect();
        assert_eq!(left, vec![fields(&held)]);
    }

    #[test]
    fn checkpoint_set_and_get() {
        let (_d, store) = open_temp();
        assert!(store.checkpoint("m1").unwrap().is_none());
        store.set_checkpoint("m1", 100).unwrap();
        assert_eq!(store.checkpoint("m1").unwrap(), Some(100));
        store.set_checkpoint("m1", 200).unwrap();
        assert_eq!(store.checkpoint("m1").unwrap(), Some(200));
    }

    /// After a module migration the interface cache must not report the OLD
    /// module: the module-aware read self-invalidates on mismatch.
    #[test]
    fn interface_cache_self_invalidates_on_module_change() {
        let dir = tempfile::tempdir().unwrap();
        let store = IndexerStore::open(&dir.path().join("t.db")).unwrap();
        let row = InterfaceRow {
            machine: "demo".into(),
            chain: "base".into(),
            module: "0x5afe00000000000000000000000000000000b003".into(),
            mode_selector: "operatingMode".into(),
            cooldown_selector_available: true,
            detected_unix: 100,
        };
        store.upsert_interface(&row).unwrap();
        // Same module (case-insensitive): row served.
        let got = store
            .get_interface_for_module("demo", "0x5AFE00000000000000000000000000000000B003")
            .unwrap();
        assert!(got.is_some());
        // Module changed (migration): row invalidated, not served…
        let got = store
            .get_interface_for_module("demo", "0x5afe00000000000000000000000000000000b002")
            .unwrap();
        assert!(got.is_none(), "stale row must not be reported");
        // …and actually deleted, so even the raw read is clean now.
        assert!(store.get_interface("demo").unwrap().is_none());
    }

    #[test]

    fn interface_detection_roundtrip_and_upsert() {
        let (_d, store) = open_temp();
        assert!(store.get_interface("m1").unwrap().is_none());
        let row = InterfaceRow {
            machine: "m1".into(),
            chain: "mainnet".into(),
            module: "0x5AfE00000000000000000000000000000000b001".into(),
            mode_selector: "operatingMode".into(),
            cooldown_selector_available: true,
            detected_unix: 100,
        };
        store.upsert_interface(&row).unwrap();
        let got = store.get_interface("m1").unwrap().unwrap();
        assert_eq!(got.mode_selector, "operatingMode");
        assert!(got.cooldown_selector_available);
        // upsert replaces
        store
            .upsert_interface(&InterfaceRow {
                mode_selector: "lockdownMode".into(),
                detected_unix: 200,
                ..row
            })
            .unwrap();
        let got = store.get_interface("m1").unwrap().unwrap();
        assert_eq!(got.mode_selector, "lockdownMode");
        assert_eq!(got.detected_unix, 200);
    }

    #[test]
    fn reset_clears_snapshots() {
        let (_d, store) = open_temp();
        store.insert_snapshot(&row("m1", 100, 1, "1.00")).unwrap();
        store.insert_snapshot(&row("m2", 100, 1, "1.00")).unwrap();
        store.reset(Some("m1")).unwrap();
        assert!(store.latest_snapshot("m1").unwrap().is_none());
        assert!(store.latest_snapshot("m2").unwrap().is_some());
        store.reset(None).unwrap();
        assert!(store.latest_snapshot("m2").unwrap().is_none());
    }

    /// A reset forgets what the chain indexer read, so events a
    /// reorg dropped do not linger in known positions after the rebuild. What
    /// Orbit itself recorded (reviews, breaker and mandate history, ledger
    /// rows) is not chain data and stays, and so do loss check holds.
    #[test]
    fn reset_forgets_synced_events_but_keeps_orbits_own_records_and_holds() {
        let (_d, store) = open_temp();
        // A deposit that a reorg later dropped, then the canonical one.
        store
            .insert_event(&pm(10, 0, "0x0a", "7", "1000", true))
            .unwrap();
        store
            .insert_event(&pm(11, 0, "0x0b", "9", "400", true))
            .unwrap();
        let mut route = pm(12, 1, "0x0c", "7", "0", false);
        route.kind = "FeedRouteRegistered".into();
        route.payload_json = r#"{"token":"0x01"}"#.into();
        store.insert_event(&route).unwrap();
        // Orbit's own records: no chain block, or a ledger row on a real one.
        let own = |block: u64, tx: &str, li: u64, kind: &str| EventRow {
            machine: "m1".into(),
            block,
            tx_hash: tx.into(),
            log_index: li,
            kind: kind.into(),
            initiator: "system".into(),
            payload_json: "{}".into(),
            ts_unix: Some(1),
        };
        for row in [
            own(0, "review:1", 0, "ReviewCreated"),
            own(0, "breaker:m1:1", 0, "BreakerTripped"),
            own(0, "mandate:x:1", 0, "MandateActivated"),
            own(u64::MAX, "budget:k", u64::MAX - 1, "BudgetReconciled"),
            own(10, "0x0a", u64::MAX - 1, "BudgetReconciled"),
        ] {
            store.insert_event(&row).unwrap();
        }
        let mut other = pm(10, 0, "0x0a", "7", "1000", true);
        other.machine = "m2".into();
        store.insert_event(&other).unwrap();
        store.set_checkpoint("m1", 12).unwrap();
        store
            .insert_bleed_observation(&BleedObsRow {
                machine: "m1".into(),
                ts_unix: 5,
                ref_id: "0x0a".into(),
                kind: "unmeasured".into(),
                realized_loss_raw: "0".into(),
                max_allowed_loss_raw: "0".into(),
                detail_json: r#"{"position_id":"7","tx_block":10}"#.into(),
            })
            .unwrap();

        store.reset(Some("m1")).unwrap();

        assert!(store.list_positions("m1").unwrap().is_empty());
        assert!(store.feed_registered_tokens("m1").unwrap().is_empty());
        assert_eq!(store.checkpoint("m1").unwrap(), None);
        let kept: Vec<String> = store
            .events_between("m1", 0, u64::MAX, 100)
            .unwrap()
            .into_iter()
            .map(|e| e.kind)
            .collect();
        assert_eq!(kept.len(), 4, "{kept:?}");
        assert!(!kept.iter().any(|k| k == "PositionManaged"), "{kept:?}");
        // The u64::MAX ledger row sorts outside a block range; it is still there.
        let budget_rows = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM events WHERE machine = 'm1' AND kind = 'BudgetReconciled'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(budget_rows, 2);
        assert_eq!(
            store.list_positions("m2").unwrap().len(),
            1,
            "another Safe is untouched"
        );
        assert_eq!(
            store.bleed_observations_since("m1", 0).unwrap().len(),
            1,
            "a reset never lifts a loss check hold"
        );

        // After the rebuild only the canonical event is back.
        store
            .insert_event(&pm(11, 0, "0x0b", "9", "400", true))
            .unwrap();
        let rows = store.list_positions("m1").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].position_id, "9");

        store.reset(None).unwrap();
        assert!(store.list_positions("m2").unwrap().is_empty());
        assert!(store.list_positions("m1").unwrap().is_empty());
    }

    /// Every kind the chain indexer writes is one a reset forgets.
    #[test]
    fn every_synced_event_kind_is_forgotten_by_a_reset() {
        use crate::chain::module::IMakinaXModule::IMakinaXModuleEvents;
        for selector in IMakinaXModuleEvents::SELECTORS {
            let topic = alloy::primitives::B256::from(*selector);
            if let Some(kind) = crate::indexer::event_sync::kind_for_topic(topic) {
                assert!(SYNCED_EVENT_KINDS.contains(&kind), "{kind}");
            }
        }
        assert!(SYNCED_EVENT_KINDS.contains(&"unknown"));
    }

    /// An atomic unit commits all of its writes or none; units
    /// nest.
    #[test]
    fn an_atomic_unit_commits_everything_or_nothing() {
        let (_d, store) = open_temp();
        let spend = |id: &str| SpendRow {
            machine: "demo".into(),
            ts_unix: 1,
            kind: "increase".into(),
            notional_raw: "1".into(),
            ref_id: id.into(),
            recipient: None,
        };
        let failed: Result<()> = store.atomically(|s| {
            s.record_spend(&spend("a"))?;
            s.atomically(|s| s.record_spend(&spend("b")))?;
            Err(Error::Internal(eyre::eyre!("interrupted")))
        });
        assert!(failed.is_err());
        assert!(
            store.spends_since("demo", 0).unwrap().is_empty(),
            "rolled back whole"
        );
        store
            .atomically(|s| {
                s.record_spend(&spend("a"))?;
                s.commit_policy_reservation("demo", "none")
            })
            .unwrap();
        assert_eq!(store.spends_since("demo", 0).unwrap().len(), 1);
    }

    /// Recording an outcome never drops the saved send slot
    /// while the send may still be live, so the cancel still sees it; a
    /// settled outcome carries what it is given.
    #[test]
    fn a_live_outcome_keeps_its_saved_send_slot() {
        let (_d, store) = open_temp();
        let probe = r#"{"broadcast_probe":{"from":"0x1111111111111111111111111111111111111111","chain":"base","nonce":7,"target":"mainnet"}}"#;
        let mut row = op("b", "pending", None);
        row.kind = "bridge".into();
        row.detail_json = probe.into();
        store.record_operation(&row).unwrap();

        let mut outcome = row.clone();
        outcome.tx_hash = Some("0xab".into());
        outcome.detail_json = r#"{"bridge":"cctp_v2","state":"sent"}"#.into();
        store.record_operation(&outcome).unwrap();
        let got = store.get_operation("b").unwrap().unwrap();
        let p = crate::reliability::parse_broadcast_probe(&got.detail_json).expect("kept");
        assert_eq!(p.nonce, 7);
        assert!(
            got.detail_json.contains("cctp_v2"),
            "the outcome is recorded too"
        );

        // The bridge resolver's compare-and-set update keeps it as well.
        let mut progressed = got.clone();
        progressed.detail_json = r#"{"bridge":"cctp_v2","state":"sent","dest_scan_from":9}"#.into();
        progressed.updated_unix = 101;
        assert!(
            store
                .record_bridge_resolution_if_unchanged(&got, &progressed, &[])
                .unwrap()
        );
        let got = store.get_operation("b").unwrap().unwrap();
        assert!(crate::reliability::parse_broadcast_probe(&got.detail_json).is_some());
        assert!(got.detail_json.contains("dest_scan_from"));

        // A send nobody could settle (manual check) may still be live.
        let mut manual = got.clone();
        manual.status = "manual_check_required".into();
        manual.detail_json = r#"{"bridge":"cctp_v2","state":"sent"}"#.into();
        store.record_operation(&manual).unwrap();
        let got = store.get_operation("b").unwrap().unwrap();
        assert!(crate::reliability::parse_broadcast_probe(&got.detail_json).is_some());

        // A settled outcome carries only what it is given.
        let mut done = got.clone();
        done.status = "reverted".into();
        done.detail_json = "{}".into();
        store.record_operation(&done).unwrap();
        let got = store.get_operation("b").unwrap().unwrap();
        assert!(crate::reliability::parse_broadcast_probe(&got.detail_json).is_none());
    }

    /// Rows written under unknown status words are mapped once at
    /// open, the mapping is idempotent, and nothing else is touched.
    #[test]
    fn old_hyperliquid_account_rows_are_mapped_to_known_statuses_at_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        {
            let store = IndexerStore::open(&path).unwrap();
            for (id, kind, status) in [
                ("c", "hyperliquid_account_action", "confirmed"),
                ("s", "hyperliquid_account_action", "submitted"),
                ("r", "hyperliquid_account_action", "rejected"),
                ("x", "execute", "confirmed"),
            ] {
                let mut row = op(id, status, None);
                row.kind = kind.into();
                row.reason_code = None;
                store.record_operation(&row).unwrap();
            }
        }
        for _ in 0..2 {
            // Opening twice: the second pass must change nothing.
            let store = IndexerStore::open(&path).unwrap();
            let status = |id: &str| store.get_operation(id).unwrap().unwrap().status;
            assert_eq!(status("c"), "executed");
            assert_eq!(status("s"), "pending");
            assert_eq!(status("r"), "precondition_missing");
            assert_eq!(status("x"), "confirmed", "other kinds are never rewritten");
            let incomplete: Vec<(String, &str)> = store
                .operations_page(OperationQuery {
                    machine: None,
                    status: None,
                    since: 0,
                    before: None,
                    limit: 50,
                    incomplete_only: true,
                })
                .unwrap()
                .into_iter()
                .map(|o| {
                    let d = crate::reliability::disposition_for(
                        &o.status,
                        o.reason_code.as_deref(),
                        o.remediation.as_deref(),
                    );
                    (o.id, d)
                })
                .filter(|(id, _)| id != "x")
                .collect();
            assert!(
                !incomplete.iter().any(|(id, _)| id == "c"),
                "{incomplete:?}"
            );
            assert!(
                incomplete.contains(&("s".into(), "inform")),
                "{incomplete:?}"
            );
            assert!(
                incomplete.contains(&("r".into(), "notify")),
                "{incomplete:?}"
            );
        }
    }
}
