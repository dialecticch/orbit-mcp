//! One-shot, re-runnable upgrade of legacy (0.1.0) state: practice rows,
//! legacy rows and orphan holds. Money records change only on proof: a practice
//! row closes only when the audit marks it as a practice run and every live
//! endpoint positively shows the transaction is absent; anything uncertain is
//! deferred, left as recorded, or surfaced as `manual_check_required`.
//! Nothing is deleted outright: practice leftovers move to the rehearsal
//! ledger, rows are marked, and every change writes an `upgrade_011:*` event
//! into the live ledger.
//!
//! Two phases: the network-free rules (3-5) run at boot; the practice proof
//! (rules 1-2) runs in a background task, each pass bounded, retried with
//! backoff, reading the audit log incrementally. Boot never waits on the
//! network.
//!
//! Every decision fails closed: an unreadable row, an audit gap, a failed
//! chain read or a row that changed since it was judged leaves things as they
//! were, and `done` is recorded only after a pass in which every rule
//! succeeded.
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use crate::{
    error::Result,
    indexer::{EventRow, IndexerStore, SpendRow, store::OperationRow},
    reliability::status,
    settings::Settings,
};

pub const FLAG: &str = "upgrade_011";
/// When the first pass ran (unix seconds). Later passes touch only rows
/// older than this; newer rows were written after the upgrade began.
pub const STARTED_FLAG: &str = "upgrade_011_started_unix";
/// Bound on one proof pass's chain reads; what is not proved by then waits.
pub const PROOF_PASS_BUDGET: Duration = Duration::from_secs(120);
/// First retry delay of the background proof; doubles per open pass with
/// the poller's cap (`portfolio::poller::backoff_delay`).
const RETRY_BASE_S: u64 = 30;
/// At boot the budget lock is tried once, never waited on.
const BOOT_LOCK_WAIT: Duration = Duration::ZERO;
const BACKGROUND_LOCK_WAIT: Duration = Duration::from_secs(5);
const PRACTICE_CLOSED: &str = "This was a practice run on a test copy, so no money moved. Orbit closed it during the update after the live network confirmed it never happened.";
const PRACTICE_UNPROVEN: &str = "This looked like a practice run, but Orbit could not confirm that it never reached the live network. Check your recent activity before acting on it.";
const PRACTICE_KEPT: &str = "This was a practice run on a test copy. This network keeps no final record, so Orbit could not confirm it never reached it; it is no longer tracked and its budget stays counted.";
const UNRESOLVED: &str = "Orbit asked to sign this but never learned whether it went out. Check your recent activity before trying again, so it does not happen twice.";

#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Report {
    pub closed_practice: usize,
    pub found_live: usize,
    /// Rows or steps left for a later pass: unproved, unreadable, changed
    /// under us, or a failed write. Any of them keeps the upgrade open.
    pub deferred: usize,
    pub flagged_unresolved: usize,
    pub released_holds: usize,
    pub trips_cleared: usize,
    pub reviews_closed: usize,
    pub practice_needs_check: usize,
    /// Practice rows on a chain with no finality record and no canary:
    /// nothing can prove them absent, so the upgrade stops tracking them and
    /// keeps their accounting (no owner task).
    pub practice_kept: usize,
    pub done: bool,
}

impl Report {
    fn merge(&mut self, o: Report) {
        self.closed_practice += o.closed_practice;
        self.found_live += o.found_live;
        self.deferred += o.deferred;
        self.flagged_unresolved += o.flagged_unresolved;
        self.released_holds += o.released_holds;
        self.trips_cleared += o.trips_cleared;
        self.reviews_closed += o.reviews_closed;
        self.practice_needs_check += o.practice_needs_check;
        self.practice_kept += o.practice_kept;
    }
}

/// Two tx hashes are the same only if both are well-formed and equal
/// ignoring hex case. Never a prefix, never free text.
fn same_hash(a: &str, b: &str) -> bool {
    crate::chain::is_tx_hash(a) && crate::chain::is_tx_hash(b) && a.eq_ignore_ascii_case(b)
}

#[derive(Debug, Default)]
pub struct AuditFacts {
    /// idempotency_key → tx hash (lowercased), for practice (`mode="dev"`)
    /// broadcasts.
    pub practice: BTreeMap<String, String>,
    /// idempotency_key → the machine its practice broadcast named.
    pub practice_machine: BTreeMap<String, String>,
    /// Keys whose practice lines name more than one transaction or machine,
    /// or something that is not a tx hash: never closed.
    pub ambiguous_practice: BTreeSet<String>,
    /// idempotency_key → timestamps of live `signature_requested` lines.
    pub signed: BTreeMap<String, Vec<i64>>,
    pub broadcast: BTreeSet<String>,
    pub refused_after_signing: BTreeSet<String>,
    /// Review ids queued for a practice run (`confirmation_queued`,
    /// `mode="dev"`). The review row's own `target` defaults to `dev`, so
    /// only this line proves a review was a practice run.
    pub practice_reviews: BTreeSet<String>,
    /// idempotency_key → when its practice broadcast was logged.
    pub practice_at: BTreeMap<String, i64>,
    /// The span the audit log covers: its earliest and latest timestamps.
    pub first_ts: Option<i64>,
    pub last_ts: Option<i64>,
    /// Live transactions logged as `executed` (receipt seen):
    /// (machine, lowercased tx hash, timestamp). Canaries for absence.
    pub live_executed: Vec<(String, String, i64)>,
    /// Every tx hash (lowercased) a live (non-`dev`) line names in its
    /// `tx_hash` field. A practice tx named here is contradicted.
    pub live_txs: BTreeSet<String>,
    /// Lines that are not readable JSON: a gap in the record. With a gap,
    /// nothing is proved from the audit log.
    pub gaps: usize,
    /// The log exists but could not be read.
    pub unreadable: bool,
    /// There is no audit log: nothing is on record, so nothing is proved.
    pub missing: bool,
    /// The byte offset where this boot's record ended (set by `seal` only
    /// after a successful read). Lines starting at or after it are newer
    /// and never count as gaps; without it, every line can be a gap.
    sealed_at: Option<u64>,
    /// Whether the line being ingested starts at or after `sealed_at`.
    post_boot: bool,
    /// The log shrank or disappeared after it was read: what it said is
    /// kept, but nothing is proved from it any more.
    pub rewritten: bool,
    /// machine → key of the last live signature request still awaiting its
    /// next line (state carried across incremental reads).
    awaiting: BTreeMap<String, String>,
}

impl AuditFacts {
    /// The audit log is whole and was being written before and after `ts`,
    /// so a signature request at or after `ts` would be on record.
    pub fn covers(&self, ts: i64) -> bool {
        self.complete()
            && self.first_ts.is_some_and(|f| f <= ts)
            && self.last_ts.is_some_and(|l| l >= ts)
    }

    /// No gap and no read error: the record can prove something.
    pub fn complete(&self) -> bool {
        self.gaps == 0 && !self.unreadable && !self.rewritten
    }

    pub fn unresolved_signing(&self, key: &str) -> bool {
        self.signed.contains_key(key)
            && !self.broadcast.contains(key)
            && !self.refused_after_signing.contains(key)
    }

    /// A line that cannot be fully read. Only lines from before this boot
    /// count: later lines never block the upgrade.
    fn gap(&mut self) {
        if !self.post_boot {
            self.gaps += 1;
        }
    }

    fn ingest(&mut self, line: &str) {
        if line.trim().is_empty() {
            return;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            self.gap();
            return;
        };
        let ts = v["timestamp_unix"].as_i64();
        if let Some(ts) = ts {
            self.first_ts = Some(self.first_ts.map_or(ts, |t| t.min(ts)));
            self.last_ts = Some(self.last_ts.map_or(ts, |t| t.max(ts)));
        }
        let mode = v["mode"].as_str().unwrap_or_default();
        let tx = v["tx_hash"].as_str().map(str::to_ascii_lowercase);
        if mode != "dev"
            && let Some(tx) = &tx
            && crate::chain::is_tx_hash(tx)
        {
            self.live_txs.insert(tx.clone());
        }
        if v["tool"] != "execute_action" {
            return;
        }
        let machine = v["machine"].as_str().unwrap_or_default().to_string();
        let params: serde_json::Value = match v["params_json"].as_str() {
            Some(p) => match serde_json::from_str(p) {
                Ok(p) => p,
                Err(_) => {
                    // A line whose params cannot be read may name any key.
                    self.gap();
                    serde_json::Value::Null
                }
            },
            None => serde_json::Value::Null,
        };
        let key = params["idempotency_key"].as_str().map(str::to_string);
        let outcome = v["outcome"].as_str().unwrap_or_default();
        if outcome == "signature_requested" && mode != "dev" && key.is_none() {
            self.gap();
        }
        // A hook refusal right after a signature request, on the same
        // machine and (when it names one) for the same key.
        if let Some(prev) = self.awaiting.remove(&machine)
            && outcome == "refused"
            && key.as_ref().is_none_or(|k| *k == prev)
            && v["error"]
                .as_str()
                .is_some_and(|e| e.contains("NOTHING WAS SENT"))
        {
            self.refused_after_signing.insert(prev);
        }
        if outcome == "executed"
            && mode != "dev"
            && let Some(tx) = &tx
            && crate::chain::is_tx_hash(tx)
            && let Some(ts) = ts
        {
            self.live_executed.push((machine.clone(), tx.clone(), ts));
        }
        match (outcome, mode, key) {
            // A practice line written after the boot boundary is newer than
            // the legacy log: only the log's legacy bytes name practice runs.
            ("broadcast" | "executed", "dev", Some(_)) if self.post_boot => {}
            ("confirmation_queued", "dev", _) if self.post_boot => {}
            ("broadcast" | "executed", "dev", Some(k)) => {
                let Some(tx) = tx else { return };
                let same_tx = self.practice.get(&k).is_none_or(|t| *t == tx);
                let same_machine = self.practice_machine.get(&k).is_none_or(|m| *m == machine);
                if !(same_tx && same_machine && crate::chain::is_tx_hash(&tx)) {
                    self.ambiguous_practice.insert(k.clone());
                }
                self.practice.insert(k.clone(), tx);
                // An undated line has no time to check against the upgrade's
                // start: it is recorded as conflicting, never skipped.
                self.practice_at.insert(k.clone(), ts.unwrap_or(i64::MAX));
                self.practice_machine.insert(k, machine);
            }
            ("signature_requested", m, Some(k)) if m != "dev" => {
                // An undated signature counts as recent: it keeps holds.
                self.signed
                    .entry(k.clone())
                    .or_default()
                    .push(ts.unwrap_or(i64::MAX));
                self.awaiting.insert(machine, k);
            }
            ("broadcast", m, Some(k)) if m != "dev" => {
                self.broadcast.insert(k);
            }
            ("confirmation_queued", "dev", _) => {
                if let Some(id) = params["pending_id"].as_str() {
                    self.practice_reviews.insert(id.to_string());
                }
            }
            _ => {}
        }
    }
}

/// Reads the audit log incrementally: each `refresh` parses only what was
/// appended since the last one. A shorter file (rotated or truncated) starts
/// over.
#[derive(Debug)]
pub struct AuditReader {
    path: PathBuf,
    offset: u64,
    facts: AuditFacts,
    /// The file read so far (device, inode): another file at the same path
    /// is a rewrite, whatever its size.
    identity: Option<(u64, u64)>,
}

#[cfg(unix)]
fn file_identity(m: &std::fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn file_identity(_m: &std::fs::Metadata) -> Option<(u64, u64)> {
    None
}

impl AuditReader {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            offset: 0,
            facts: AuditFacts::default(),
            identity: None,
        }
    }

    pub fn facts(&self) -> &AuditFacts {
        &self.facts
    }

    /// Mark everything read so far as this boot's record. Lines read later
    /// are newer and never gaps.
    pub fn seal(&mut self) {
        // Only a read that succeeded marks where this boot's record ends.
        // After a failed one nothing is known to be new.
        // With no log at boot there is no boundary: a log that appears
        // later is all legacy record.
        if !self.facts.unreadable && !self.facts.missing {
            self.facts.sealed_at = Some(self.offset);
        }
    }

    /// Ingest complete lines appended since the last call. A trailing line
    /// without its newline is left for the next call (it may be mid-write).
    pub fn refresh(&mut self) {
        self.read(false)
    }

    fn read(&mut self, include_tail: bool) {
        let mut file = match std::fs::File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if self.offset > 0 {
                    // It was there and is gone: keep what it said.
                    self.facts.rewritten = true;
                } else {
                    // No log (yet): nothing on record.
                    self.facts.missing = true;
                }
                return;
            }
            Err(_) => {
                self.facts.unreadable = true;
                return;
            }
        };
        let (len, identity) = match file.metadata() {
            Ok(m) if m.is_file() => (m.len(), file_identity(&m)),
            _ => {
                self.facts.unreadable = true;
                return;
            }
        };
        match (self.identity, identity) {
            (Some(was), Some(now)) if was != now => {
                // Another file at the same path: keep what the old one said,
                // prove nothing more.
                self.facts.rewritten = true;
                return;
            }
            (None, Some(now)) => self.identity = Some(now),
            _ => {}
        }
        if len < self.offset {
            // Shrunk under us: keep what it said, prove nothing from it.
            self.facts.rewritten = true;
            return;
        }
        let mut buf = Vec::new();
        if file.seek(SeekFrom::Start(self.offset)).is_err() || file.read_to_end(&mut buf).is_err() {
            self.facts.unreadable = true;
            return;
        }
        self.facts.unreadable = false;
        self.facts.missing = false;
        let end = if include_tail {
            buf.len()
        } else {
            buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1)
        };
        let mut start = self.offset;
        for raw in buf[..end].split(|b| *b == b'\n') {
            let line_len = raw.len() as u64 + 1;
            self.facts.post_boot = self.facts.sealed_at.is_some_and(|s| start >= s);
            self.facts.ingest(&String::from_utf8_lossy(raw));
            start += line_len;
        }
        self.facts.post_boot = false;
        self.offset += end as u64;
    }
}

/// The whole audit log, read once (a final line without its newline counts).
pub fn read_audit(path: &Path) -> AuditFacts {
    let mut r = AuditReader::new(path);
    r.read(true);
    r.facts
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Present,
    Absent,
    Unknown,
    /// Every endpoint answered and none has it, but the chain keeps no
    /// `finalized` record and there is no canary, so absence can never be
    /// proved (the same rule `bridges::absence` applies: such a row is never
    /// closed by Orbit; its accounting is kept).
    NeverProvable,
}

/// What lets a provider's "no such transaction" count as proof: its
/// transaction index may be pruned, so a null alone proves nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Anchor {
    /// The block the run was recorded in: read that block itself.
    pub block: Option<u64>,
    /// A live transaction of the same machine from before the run: if the
    /// provider still finds it, its index reaches back far enough.
    pub canary: Option<String>,
}

/// The canary rule lives with the rest of the absence proof
/// (`bridges::absence::canary_check`); this maps its verdict.
async fn canary_everywhere(
    settings: &Settings,
    chain: &str,
    tx_hash: &str,
    canary: &str,
    check_tx: bool,
) -> Presence {
    use crate::bridges::absence::{CanaryProof, canary_check};
    match canary_check(settings, chain, tx_hash, canary, check_tx).await {
        CanaryProof::Present => Presence::Present,
        CanaryProof::Absent => Presence::Absent,
        CanaryProof::Unknown => Presence::Unknown,
    }
}

/// JSON-RPC codes with which an endpoint says it has no `finalized` tag:
/// `-32602` (invalid params, as for the bridge sweep) and `-32601` (method
/// not found), so a chain answering either still lets the upgrade finish.
const UPGRADE_NO_FINALITY: &[i64] = &[-32602, -32601];

/// One positive-evidence rule for absence, shared with the bridge sweep. With
/// a recorded block, the proof is [`crate::bridges::absence::observe`] with
/// `Evidence::Mined`: every endpoint on the right chain answers null for the
/// transaction and its receipt, serves a `finalized` head at or past the
/// block, and returns that block (all endpoints naming the same block) without
/// the transaction. A recorded block may be a practice copy's number, so when
/// a canary exists it is required as well. With no block, only the canary can
/// prove absence; with neither, the network is only asked whether the run is
/// there (`Evidence::PresenceOnly`). Any error, null block or disagreement is
/// `Unknown`; a chain with no `finalized` record proves absence only by the
/// canary, and is otherwise `NeverProvable`.
pub async fn presence(
    settings: &Settings,
    chain: &str,
    tx_hash: &str,
    anchor: &Anchor,
) -> Presence {
    use crate::bridges::absence::{Evidence, SourceTx, observe, observe_with_no_finality_codes};
    if !crate::chain::is_tx_hash(tx_hash) {
        return Presence::Unknown;
    }
    // The canary proof and the recorded-block proof are positive
    // observations, so they count as positive evidence under the
    // audit-evidence gate.
    match (anchor.block, anchor.canary.as_deref()) {
        (Some(block), canary) => {
            match observe_with_no_finality_codes(
                settings,
                chain,
                tx_hash,
                &Evidence::Mined { block },
                UPGRADE_NO_FINALITY,
            )
            .await
            {
                SourceTx::Present => Presence::Present,
                SourceTx::Absent { .. } => match canary {
                    None => Presence::Absent,
                    Some(c) => canary_everywhere(settings, chain, tx_hash, c, false).await,
                },
                // No finality record: the block proves nothing; every endpoint
                // already answered null for the run, so the canary is the
                // remaining proof. A saved send slot used at `latest` never
                // applies: a practice candidate has no live send slot (a
                // probed row is contradicted).
                SourceTx::NoFinality { .. } => match canary {
                    Some(c) => canary_everywhere(settings, chain, tx_hash, c, false).await,
                    None => Presence::NeverProvable,
                },
                SourceTx::SlotOpen | SourceTx::Unobservable => Presence::Unknown,
            }
        }
        (None, Some(c)) => canary_everywhere(settings, chain, tx_hash, c, true).await,
        // Nothing can prove absence, but the network can still show the
        // run was live.
        (None, None) => match observe(settings, chain, tx_hash, &Evidence::PresenceOnly).await {
            SourceTx::Present => Presence::Present,
            _ => Presence::Unknown,
        },
    }
}

fn marker(kind: &str, key: &str) -> String {
    format!("upgrade_011:{kind}:{key}")
}

fn event(machine: &str, kind: &str, key: &str, payload: serde_json::Value, now: i64) -> EventRow {
    EventRow {
        machine: machine.into(),
        block: 0,
        tx_hash: marker(kind, key),
        log_index: 0,
        kind: kind.into(),
        initiator: "system".into(),
        payload_json: payload.to_string(),
        ts_unix: Some(now),
    }
}

/// The actions behind a breaker trip: `TripEvidence.actions[].ref_id`
/// (a tx hash or an idempotency key), as recorded. `None` when the evidence
/// does not have that shape, or names an action without a ref: such a trip
/// is never lifted by the upgrade.
fn trip_action_refs(evidence_json: &str) -> Option<Vec<String>> {
    let v: serde_json::Value = serde_json::from_str(evidence_json).ok()?;
    let actions = v.get("actions")?.as_array()?;
    let mut out = Vec::new();
    for a in actions {
        out.push(a.get("ref_id")?.as_str()?.to_string());
    }
    (!out.is_empty()).then_some(out)
}

/// Practice runs closed so far: their tx hashes (lowercased) and keys
/// (exact). A ref is matched by its type: a hash against hashes ignoring hex
/// case, anything else against keys exactly.
#[derive(Default)]
struct Settled {
    txs: BTreeSet<String>,
    keys: BTreeSet<String>,
}

impl Settled {
    fn contains(&self, r: &str) -> bool {
        if crate::chain::is_tx_hash(r) {
            self.txs.contains(&r.to_ascii_lowercase())
        } else {
            self.keys.contains(r)
        }
    }
}

/// The first pass's start time, recorded once. `None` if it cannot be
/// recorded (the pass then waits: without it no row can be dated).
fn started_at(g: &IndexerStore, now: i64) -> Option<i64> {
    match g.get_flag(STARTED_FLAG) {
        Ok(Some(v)) => v.parse().ok(),
        Ok(None) => g
            .set_flag(STARTED_FLAG, &now.to_string())
            .ok()
            .map(|()| now),
        Err(_) => None,
    }
}

/// Whether a ledger row records a send probe (`broadcast_probe` at the top
/// of its detail). Detail that will not parse counts as probed: fail closed.
fn has_broadcast_probe(detail_json: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(detail_json)
        .map_or(true, |v| v.get("broadcast_probe").is_some())
}

/// The fields a decision was made on; a row is written only if they are
/// unchanged when re-read inside the writing transaction.
fn same_op(a: &OperationRow, b: &OperationRow) -> bool {
    a.machine == b.machine
        && a.status == b.status
        && a.tx_hash == b.tx_hash
        && a.updated_unix == b.updated_unix
        && a.detail_json == b.detail_json
}

fn same_hold(a: &SpendRow, b: &SpendRow) -> bool {
    a.machine == b.machine
        && a.ref_id == b.ref_id
        && a.ts_unix == b.ts_unix
        && a.kind == b.kind
        && a.notional_raw == b.notional_raw
        && a.recipient == b.recipient
}

/// A practice row the audit names and the ledger does not contradict.
struct Candidate {
    key: String,
    tx: String,
    machine: String,
    chain: String,
    anchor: Anchor,
    /// The ledger row as judged, if any: closed only if still the same.
    op: Option<OperationRow>,
    /// When the upgrade started: the row must predate it.
    started: i64,
}

impl Candidate {
    /// Nothing can ever prove it absent: no block and no canary.
    fn structural(&self) -> bool {
        self.anchor.block.is_none() && self.anchor.canary.is_none()
    }

    fn unprovable(&self, why: &'static str) -> Unprovable {
        Unprovable {
            key: self.key.clone(),
            machine: self.machine.clone(),
            op: self.op.clone(),
            why,
        }
    }
}

/// A practice row that can never be proved either way.
struct Unprovable {
    key: String,
    machine: String,
    op: Option<OperationRow>,
    why: &'static str,
}

#[derive(Default)]
struct Picks {
    candidates: Vec<Candidate>,
    /// Never provable: a manual check after a full pass.
    unprovable: Vec<Unprovable>,
    /// Practice lines whose records conflict: left exactly as recorded,
    /// but recorded as such before the upgrade can finish.
    conflicting: Vec<(String, String)>,
    /// Rows that could not be read this pass.
    deferred: usize,
}

fn practice_candidates(
    g: &IndexerStore,
    settings: &Settings,
    facts: &AuditFacts,
    started: i64,
) -> Picks {
    let mut out = Picks::default();
    if !facts.complete() {
        return out;
    }
    for (key, tx) in &facts.practice {
        // Every practice line here is from the legacy log bytes (later ones
        // are never ingested as practice). One undated, or dated after the
        // upgrade started, cannot be placed: it is recorded as conflicting.
        let dated_before = facts.practice_at.get(key).is_some_and(|t| *t < started);
        let Some(machine) = facts.practice_machine.get(key) else {
            continue;
        };
        let mut settled = false;
        let mut unread = false;
        for kind in [
            "PracticeRunClosed",
            "PracticeRunFoundLive",
            "PracticeRunNeedsCheck",
            "PracticeRunConflicting",
            "PracticeRunKept",
        ] {
            match g.has_event_tx(&marker(kind, key)) {
                Ok(true) => settled = true,
                Ok(false) => {}
                Err(_) => unread = true,
            }
        }
        if unread {
            out.deferred += 1;
            continue;
        }
        if settled {
            continue;
        }
        let (Ok(op), Ok(execution), Ok(events), Ok(same_tx_ops), Ok(attempted)) = (
            g.get_operation(key),
            g.get_execution(key),
            g.events_by_tx_on(machine, tx),
            g.operations_by_tx_hash(tx),
            g.has_attempts(key),
        ) else {
            out.deferred += 1;
            continue;
        };
        // Proof needs one unambiguous practice fact and no live one: no live
        // line for its key or naming its transaction, and no other ledger
        // row naming its transaction.
        // The ledger row must exist, predate the upgrade and record no send
        // probe: a probed row was a send attempt on the live path.
        let row_is_old = op
            .as_ref()
            .is_some_and(|o| o.created_unix < started && !has_broadcast_probe(&o.detail_json));
        let contradicted = facts.ambiguous_practice.contains(key)
            || !dated_before
            || !row_is_old
            || !crate::chain::is_tx_hash(tx)
            || facts.signed.contains_key(key)
            || facts.broadcast.contains(key)
            || facts.live_txs.contains(tx)
            || same_tx_ops.iter().any(|o| o.id != *key)
            // Attempted by a newer version itself: not a legacy leftover.
            || attempted;
        let names_tx = |t: &Option<String>| t.as_ref().is_none_or(|t| same_hash(t, tx));
        let op_ok = op
            .as_ref()
            .is_none_or(|o| o.machine == *machine && names_tx(&o.tx_hash));
        let exec_ok = execution
            .as_ref()
            .is_none_or(|e| e.machine == *machine && names_tx(&e.tx_hash));
        if contradicted || !op_ok || !exec_ok {
            tracing::warn!(op = %key, "0.1.1 upgrade: a run the audit marks as practice has conflicting records; left as recorded");
            out.conflicting.push((key.clone(), machine.clone()));
            continue;
        }
        let Some(cfg) = settings.machines.get(machine) else {
            // Its machine is no longer configured: no chain to ask, ever.
            out.unprovable.push(Unprovable {
                key: key.clone(),
                machine: machine.clone(),
                op,
                why: "its machine is no longer configured, so the live network cannot be asked",
            });
            continue;
        };
        // The block it was recorded in: its execution row, else its
        // earliest synced chain event (block 0 is a marker, not a block).
        let event_block = events.iter().map(|e| e.block).filter(|b| *b > 0).min();
        let at = facts.practice_at.get(key).copied().unwrap_or(i64::MIN);
        let canary = facts
            .live_executed
            .iter()
            .filter(|(m, t, ts)| m == machine && *ts <= at && *t != *tx)
            .max_by_key(|(_, _, ts)| *ts)
            .map(|(_, t, _)| t.clone());
        out.candidates.push(Candidate {
            key: key.clone(),
            tx: tx.clone(),
            machine: machine.clone(),
            chain: cfg.chain.clone(),
            anchor: Anchor {
                block: execution.and_then(|e| e.block).or(event_block),
                canary,
            },
            op,
            started,
        });
    }
    out
}

/// Surface a practice row that can never be proved as needing a manual
/// check (compare-and-set). Its holds and any pause stay; the marker makes
/// it settled. `Ok(false)` if the row changed since it was judged, or was
/// settled meanwhile: the caller counts it as deferred and re-judges it.
fn mark_needs_check(g: &IndexerStore, u: &Unprovable, now: i64) -> Result<bool> {
    g.atomically(|g| {
        if g.has_event_tx(&marker("PracticeRunNeedsCheck", &u.key))?
            || g.has_event_tx(&marker("PracticeRunClosed", &u.key))?
        {
            return Ok(false);
        }
        let current = g.get_operation(&u.key)?;
        match (&current, &u.op) {
            (None, None) => {}
            (Some(a), Some(b)) if same_op(a, b) => {}
            _ => return Ok(false),
        }
        if let Some(mut o) = current {
            let mut detail: serde_json::Value =
                serde_json::from_str(&o.detail_json).unwrap_or_else(|_| serde_json::json!({}));
            detail["upgrade_011"] = serde_json::json!({
                "superseded_status": o.status, "superseded_reason": o.reason,
                "evidence": u.why, "at_unix": now,
            });
            o.status = status::MANUAL_CHECK_REQUIRED.into();
            o.reason = Some(PRACTICE_UNPROVEN.into());
            o.remediation = Some(PRACTICE_UNPROVEN.into());
            o.detail_json = detail.to_string();
            o.updated_unix = now;
            g.record_operation(&o)?;
        }
        g.insert_event(&event(
            &u.machine,
            "PracticeRunNeedsCheck",
            &u.key,
            serde_json::json!({"op": u.key, "note": u.why}),
            now,
        ))?;
        Ok(true)
    })
}

/// A practice run on a chain with no finality record and no canary. In one
/// compare-and-set unit: the row moves to a closed, silent status (no longer
/// reconciled or listed), its breaker losses move to the rehearsal ledger, and
/// the `PracticeRunKept` marker is written. Its hold, spend and execution
/// stay, so caps stay conservative. `Ok(false)` if the row changed or was
/// settled meanwhile.
fn keep_practice(
    g: &IndexerStore,
    rehearsal: &mut Rehearsal<'_>,
    c: &Candidate,
    now: i64,
) -> Result<bool> {
    g.atomically(|g| {
        for kind in [
            "PracticeRunClosed",
            "PracticeRunNeedsCheck",
            "PracticeRunKept",
        ] {
            if g.has_event_tx(&marker(kind, &c.key))? {
                return Ok(false);
            }
        }
        let current = g.get_operation(&c.key)?;
        match (&current, &c.op) {
            (Some(a), Some(b)) if same_op(a, b) => {}
            _ => return Ok(false),
        }
        let losses = g.bleed_observations_for_ref_on(&c.machine, &c.tx)?;
        if !losses.is_empty() {
            let r = rehearsal.get()?;
            let have = r.bleed_observations_for_ref(&c.tx)?;
            for o in &losses {
                if !have
                    .iter()
                    .any(|h| h.ts_unix == o.ts_unix && h.kind == o.kind && h.machine == o.machine)
                {
                    r.insert_bleed_observation(o)?;
                }
            }
        }
        let moved_losses = g.delete_bleed_observations_for_ref_on(&c.machine, &c.tx)?;
        let evidence = serde_json::json!({
            "evidence": "the audit log marks it as a practice run; this network keeps no final record and no earlier live transaction could be checked, so its absence cannot be proved",
            "moved_to_practice_ledger": {"breaker_losses": moved_losses},
            "budget_kept": true,
            "at_unix": now,
        });
        if let Some(mut o) = current {
            let mut detail: serde_json::Value =
                serde_json::from_str(&o.detail_json).unwrap_or_else(|_| serde_json::json!({}));
            let mut note = evidence.clone();
            note["superseded_status"] = serde_json::json!(o.status);
            note["superseded_reason"] = serde_json::json!(o.reason);
            detail["upgrade_011"] = note;
            o.status = status::DEV_COMPLETED.into();
            o.reason_code = Some("practice_kept".into());
            o.reason = Some(PRACTICE_KEPT.into());
            o.remediation = None;
            o.detail_json = detail.to_string();
            o.updated_unix = now;
            g.record_operation(&o)?;
        }
        let mut payload = evidence;
        payload["op"] = serde_json::json!(c.key);
        g.insert_event(&event(&c.machine, "PracticeRunKept", &c.key, payload, now))?;
        Ok(true)
    })
}

/// The rehearsal ledger, opened only when something must move into it.
struct Rehearsal<'a> {
    settings: &'a Settings,
    store: Option<IndexerStore>,
}

impl Rehearsal<'_> {
    fn get(&mut self) -> Result<&IndexerStore> {
        if self.store.is_none() {
            let path =
                crate::indexer::separate_rehearsal_db_path(&self.settings.mcp.position_index_db)?;
            self.store = Some(IndexerStore::open(&path)?);
        }
        Ok(self.store.as_ref().expect("opened above"))
    }
}

/// Move one proven practice run out of the live ledger, in one live
/// transaction: re-check the row is as judged, copy its leftovers into the
/// rehearsal ledger, remove them, release its budget, mark the row and write
/// the marker event. `Ok(false)` if the row changed since it was judged.
/// Re-runnable: every copy is skip-if-present and the marker is written last.
fn close_practice(
    g: &IndexerStore,
    rehearsal: &mut Rehearsal<'_>,
    c: &Candidate,
    now: i64,
) -> Result<bool> {
    let bridge_sent = format!("bridge:{}:sent", c.key);
    g.atomically(|g| {
        let current = g.get_operation(&c.key)?;
        let unchanged = match (&current, &c.op) {
            (None, None) => true,
            (Some(a), Some(b)) => same_op(a, b),
            _ => false,
        };
        if !unchanged || g.has_event_tx(&marker("PracticeRunClosed", &c.key))? {
            return Ok(false);
        }
        // Re-checked on the row as it is now: it predates the upgrade and
        // records no send probe.
        if !current
            .as_ref()
            .is_some_and(|o| o.created_unix < c.started && !has_broadcast_probe(&o.detail_json))
        {
            return Ok(false);
        }
        let execution = g.get_execution(&c.key)?;
        if execution
            .as_ref()
            .is_some_and(|e| e.machine != c.machine || !e.tx_hash.as_ref().is_none_or(|t| same_hash(t, &c.tx)))
        {
            return Ok(false);
        }
        let losses = g.bleed_observations_for_ref_on(&c.machine, &c.tx)?;
        let mut events = g.events_by_tx_on(&c.machine, &c.tx)?;
        events.extend(g.events_by_tx_on(&c.machine, &bridge_sent)?);
        let holds: Vec<SpendRow> = g
            .all_policy_reservations()?
            .into_iter()
            .filter(|h| h.ref_id == c.key && h.machine == c.machine)
            .collect();
        if execution.is_some() || !losses.is_empty() || !events.is_empty() || !holds.is_empty() {
            let r = rehearsal.get()?;
            if let Some(ex) = &execution
                && r.get_execution(&ex.idempotency_key)?.is_none()
            {
                r.insert_execution(ex)?;
            }
            let have = r.bleed_observations_for_ref(&c.tx)?;
            for o in &losses {
                if !have.iter().any(|h| h.ts_unix == o.ts_unix && h.kind == o.kind && h.machine == o.machine) {
                    r.insert_bleed_observation(o)?;
                }
            }
            for e in &events {
                r.insert_event(e)?;
            }
            let present = r.all_policy_reservations()?;
            for h in &holds {
                if !present
                    .iter()
                    .any(|p| p.machine == h.machine && p.ref_id == h.ref_id)
                {
                    r.reserve_policy(h)?;
                }
            }
        }
        let moved_execution = g.take_execution(&c.key)?.is_some();
        let moved_losses = g.delete_bleed_observations_for_ref_on(&c.machine, &c.tx)?;
        let mut rewind: BTreeMap<String, u64> = BTreeMap::new();
        let chain_events = g.delete_events_by_tx_on(&c.machine, &c.tx)?;
        let markers = g.delete_events_by_tx_on(&c.machine, &bridge_sent)?;
        let moved_events = chain_events.len() + markers.len();
        // Only a synced chain event moves the checkpoint. The bridge marker
        // (and any row without a block) sits at block 0: rewinding to it
        // would resync the machine from genesis.
        for (m, block) in chain_events.into_iter().filter(|(_, b)| *b > 0) {
            let e = rewind.entry(m).or_insert(block);
            *e = (*e).min(block);
        }
        for (m, block) in &rewind {
            if g.checkpoint(m)?.is_some_and(|cp| cp >= *block) {
                g.set_checkpoint(m, block.saturating_sub(1))?;
            }
        }
        let mut moved_holds = 0usize;
        for h in &holds {
            if g.discard_policy_reservation(&h.machine, &h.ref_id)?.is_some() {
                moved_holds += 1;
            }
        }
        let released_spend = g.release_spend(&c.machine, &c.key, now)?.is_some();
        let evidence = serde_json::json!({
            "evidence": "the audit log marks it as a practice run; every live endpoint showed no such transaction",
            "moved_to_practice_ledger": {
                "execution": moved_execution, "breaker_losses": moved_losses,
                "events": moved_events, "budget_holds": moved_holds,
            },
            "budget_released": released_spend,
            "at_unix": now,
        });
        if let Some(mut o) = current {
            let mut detail: serde_json::Value =
                serde_json::from_str(&o.detail_json).unwrap_or_else(|_| serde_json::json!({}));
            let mut note = evidence.clone();
            note["superseded_status"] = serde_json::json!(o.status);
            detail["upgrade_011"] = note;
            o.status = status::DEV_COMPLETED.into();
            o.reason = Some(PRACTICE_CLOSED.into());
            o.remediation = None;
            o.detail_json = detail.to_string();
            o.updated_unix = now;
            g.record_operation(&o)?;
        }
        let mut payload = evidence;
        payload["op"] = serde_json::json!(c.key);
        g.insert_event(&event(&c.machine, "PracticeRunClosed", &c.key, payload, now))?;
        Ok(true)
    })
}

/// Holds the policy-budget lock (`<state>/policy.lock`) the execute path
/// takes, so the upgrade never releases a hold an execution is still using.
/// Both builds take it before changing any row.
#[cfg(feature = "write")]
async fn budget_lock(settings: &Settings, wait: Duration) -> Option<Box<dyn std::any::Any + Send>> {
    match crate::writes::send_gate::SendGate::at(settings.state_dir().join("policy.lock"))
        .with_wait(wait)
        .lock()
        .await
    {
        Ok(g) => Some(Box::new(g)),
        Err(e) => {
            tracing::warn!(error = %e, "0.1.1 upgrade: budget lock busy; retrying later");
            None
        }
    }
}

/// The read-only build has no send gate; it takes the same `flock`.
#[cfg(not(feature = "write"))]
async fn budget_lock(settings: &Settings, wait: Duration) -> Option<Box<dyn std::any::Any + Send>> {
    let path = settings.state_dir().join("policy.lock");
    let started = tokio::time::Instant::now();
    loop {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .ok()?;
        match crate::file_lock::ExclusiveFileLock::try_lock(file) {
            Ok(Some(lock)) => return Some(Box::new(lock)),
            Ok(None) if started.elapsed() < wait => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            _ => {
                tracing::warn!("0.1.1 upgrade: budget lock busy; retrying later");
                return None;
            }
        }
    }
}

fn is_done(store: &Arc<Mutex<IndexerStore>>) -> bool {
    matches!(store.lock().unwrap().get_flag(FLAG), Ok(Some(v)) if v == "done")
}

fn log_pass(r: &Report, phase: &str) {
    if *r
        != (Report {
            done: r.done,
            ..Report::default()
        })
    {
        tracing::info!(report = ?r, phase, "0.1.1 upgrade pass");
    }
}

/// One full pass: the network-free rules, then the practice proof, then
/// `done` if nothing was deferred anywhere. Used by the background task.
pub async fn run(store: &Arc<Mutex<IndexerStore>>, settings: &Settings, now: i64) -> Report {
    let facts = read_audit(&settings.mcp.audit_log);
    pass(
        store,
        settings,
        &facts,
        now,
        BACKGROUND_LOCK_WAIT,
        PROOF_PASS_BUDGET,
    )
    .await
}

async fn pass(
    store: &Arc<Mutex<IndexerStore>>,
    settings: &Settings,
    facts: &AuditFacts,
    now: i64,
    lock_wait: Duration,
    budget: Duration,
) -> Report {
    if is_done(store) {
        return Report {
            done: true,
            ..Report::default()
        };
    }
    let mut r = run_local(store, settings, facts, now, lock_wait).await;
    r.merge(run_practice(store, settings, facts, now, lock_wait, budget).await);
    // Only a pass in which every rule succeeded finishes the upgrade.
    if r.deferred == 0 && store.lock().unwrap().set_flag(FLAG, "done").is_ok() {
        r.done = true;
    }
    log_pass(&r, "full");
    r
}

/// Boot: the network-free rules only (3-5), with the budget lock tried once.
/// Returns the audit reader the background proof continues from.
pub async fn boot(store: &Arc<Mutex<IndexerStore>>, settings: &Settings, now: i64) -> AuditReader {
    let mut reader = AuditReader::new(&settings.mcp.audit_log);
    if !is_done(store) {
        reader = refreshed(reader).await;
        // What is on file now is the legacy record; later lines are newer.
        reader.seal();
        let r = run_local(store, settings, reader.facts(), now, BOOT_LOCK_WAIT).await;
        log_pass(&r, "boot");
    }
    reader
}

/// Refresh the reader off the async runtime (the log can be large).
async fn refreshed(reader: AuditReader) -> AuditReader {
    refreshed_with(reader, AuditReader::refresh).await
}

async fn refreshed_with(mut reader: AuditReader, read: fn(&mut AuditReader)) -> AuditReader {
    let path = reader.path.clone();
    tokio::task::spawn_blocking(move || {
        read(&mut reader);
        reader
    })
    .await
    .unwrap_or_else(|_| {
        // The read panicked and took the reader with it. What it knew is
        // gone, so nothing is proved from this log for the rest of the boot.
        let mut r = AuditReader::new(&path);
        r.facts.rewritten = true;
        r
    })
}

/// The practice proof in its own task: a bounded pass, then backoff, until
/// a pass finishes the upgrade. Never blocks the caller.
pub fn spawn_background(
    store: Arc<Mutex<IndexerStore>>,
    settings: Arc<RwLock<Settings>>,
    mut reader: AuditReader,
) {
    tokio::spawn(async move {
        let mut open_passes = 0u32;
        while !is_done(&store) {
            let s = settings.read().unwrap().clone();
            reader = refreshed(reader).await;
            let now = chrono::Utc::now().timestamp();
            let r = pass(
                &store,
                &s,
                reader.facts(),
                now,
                BACKGROUND_LOCK_WAIT,
                PROOF_PASS_BUDGET,
            )
            .await;
            if r.done {
                break;
            }
            let delay = crate::portfolio::poller::backoff_delay(RETRY_BASE_S, open_passes);
            open_passes = open_passes.saturating_add(1);
            tokio::time::sleep(Duration::from_secs(delay)).await;
        }
    });
}

/// Rules 3-5. Never touches the network.
pub async fn run_local(
    store: &Arc<Mutex<IndexerStore>>,
    settings: &Settings,
    facts: &AuditFacts,
    now: i64,
    lock_wait: Duration,
) -> Report {
    let mut r = Report::default();
    if facts.missing {
        // No audit log: every rule here needs it, so nothing is changed. If
        // the ledger holds anything from before the upgrade, wait for the
        // log rather than finish over records nobody judged.
        tracing::warn!("0.1.1 upgrade: no audit log; 0.1.0 records are left as they are");
        let g = store.lock().unwrap();
        match started_at(&g, now).map(|started| g.has_rows_before(started)) {
            Some(Ok(false)) => {}
            _ => r.deferred += 1,
        }
        return r;
    }
    if facts.unreadable {
        r.deferred += 1;
    }
    let Some(_budget) = budget_lock(settings, lock_wait).await else {
        r.deferred += 1;
        return r;
    };
    let g = store.lock().unwrap();
    let Some(started) = started_at(&g, now) else {
        r.deferred += 1;
        return r;
    };

    // 3. reviews a practice run queued: only a review the audit log says was
    // queued for a practice run is closed; the rest stay as they are.
    match g.pending_reviews_targeting("dev") {
        Err(_) => r.deferred += 1,
        Ok(reviews) => {
            for p in reviews {
                if p.created_unix >= started {
                    continue; // written after the upgrade began
                }
                if !facts.practice_reviews.contains(&p.id) {
                    tracing::warn!(pending_id = %p.id, "0.1.1 upgrade: a review recorded for a test copy has no audit record of being a practice run; left open");
                    continue;
                }
                let closed = g.atomically(|g| {
                    let Some(now_row) = g.get_pending(&p.id)? else {
                        return Ok(false);
                    };
                    if now_row.status != p.status || now_row.target != "dev" {
                        return Ok(false);
                    }
                    g.set_pending_status(&p.id, "expired", None)?;
                    g.record_review_event(&p.machine, &p.id, "ReviewExpired", "expired", "system",
                        serde_json::json!({"reason": "this practice-run review was closed during the update; nothing was sent"}), now)?;
                    Ok(true)
                });
                match closed {
                    Ok(true) => r.reviews_closed += 1,
                    _ => r.deferred += 1,
                }
            }
        }
    }
    // 4. legacy-downgraded unresolved sends
    for key in facts.signed.keys().filter(|k| facts.unresolved_signing(k)) {
        let o = match g.get_operation(key) {
            Ok(Some(o)) => o,
            Ok(None) => continue,
            Err(_) => {
                r.deferred += 1;
                continue;
            }
        };
        // An operation the current version has already attempted is judged by
        // its own attempt history, slot marker and hold table.
        match g.has_attempts(key) {
            Ok(false) => {}
            Ok(true) => continue,
            Err(_) => {
                r.deferred += 1;
                continue;
            }
        }
        // Only the four pre-send failure statuses a legacy version could
        // downgrade an unresolved send to. Statuses the current version
        // settles itself (`cancelled`, `not_on_chain`, attested outcomes) are
        // never repaired.
        let downgraded = o.created_unix < started
            && o.updated_unix < started
            && o.tx_hash.is_none()
            && matches!(
                o.status.as_str(),
                status::RPC_UNAVAILABLE
                    | status::PRECONDITION_MISSING
                    | status::SIM_FAILED
                    | status::POLICY_DENIED
            )
            && !has_broadcast_probe(&o.detail_json);
        if !downgraded {
            continue;
        }
        let flagged = g.atomically(|g| {
            let Some(mut cur) = g.get_operation(key)? else {
                return Ok(false);
            };
            if !same_op(&cur, &o) {
                return Ok(false);
            }
            let mut detail: serde_json::Value =
                serde_json::from_str(&cur.detail_json).unwrap_or_else(|_| serde_json::json!({}));
            detail["upgrade_011"] = serde_json::json!({"superseded_status": cur.status, "superseded_reason": cur.reason, "evidence": "a signature was requested and no broadcast was ever recorded", "at_unix": now});
            let superseded = cur.status.clone();
            cur.status = status::MANUAL_CHECK_REQUIRED.into();
            cur.reason = Some(UNRESOLVED.into());
            cur.remediation = Some(UNRESOLVED.into());
            cur.detail_json = detail.to_string();
            cur.updated_unix = now;
            g.record_operation(&cur)?;
            g.insert_event(&event(&cur.machine, "SendNeedsCheck", key,
                serde_json::json!({"op": key, "superseded_status": superseded, "note": "Orbit asked to sign this and never learned whether it was sent"}), now))?;
            Ok(true)
        });
        match flagged {
            Ok(true) => r.flagged_unresolved += 1,
            _ => r.deferred += 1,
        }
    }
    // 5. orphaned holds: a hold no send can still be using.
    let holds = match g.all_policy_reservations() {
        Ok(h) => h,
        Err(_) => {
            r.deferred += 1;
            Vec::new()
        }
    };
    for hold in holds {
        // Only a legacy hold, inside the span a whole audit log covers, and
        // not a practice run's (rule 1 moves those). Every hold a current
        // attempt creates or reuses is dated at that attempt, after the
        // upgrade started, so this time test keeps per-attempt holds
        // (ref_id = idempotency key) out of this rule.
        if hold.ts_unix >= started
            || !facts.covers(hold.ts_unix)
            || facts.practice.contains_key(&hold.ref_id)
        {
            continue;
        }
        // Any live signature for its key keeps the hold, whatever the clock
        // said (legacy keys are never reused).
        if facts.signed.contains_key(&hold.ref_id) {
            continue;
        }
        // Decide and release in one transaction, on what is there now.
        let released = g.atomically(|g| {
            let still = g
                .all_policy_reservations()?
                .into_iter()
                .any(|h| same_hold(&h, &hold));
            if !still || g.get_execution(&hold.ref_id)?.is_some() {
                return Ok(None);
            }
            // A row with a hash or a send probe sent something: its hold may
            // be its only charge.
            if let Some(o) = g.get_operation(&hold.ref_id)?
                && (o.tx_hash.is_some()
                    || has_broadcast_probe(&o.detail_json)
                    || matches!(
                        o.status.as_str(),
                        status::PENDING
                            | status::SEND_UNCONFIRMED
                            | status::RECEIPT_UNCONFIRMED
                            | status::MANUAL_CHECK_REQUIRED
                            | status::EXECUTED_ATTESTED
                    ))
            {
                return Ok(None);
            }
            g.insert_event(&event(&hold.machine, "HoldReleased", &hold.ref_id,
                serde_json::json!({"op": hold.ref_id, "kind": hold.kind, "amount_raw": hold.notional_raw,
                    "held_since_unix": hold.ts_unix, "recipient": hold.recipient,
                    "reason": "budget held by an attempt that stopped before asking to sign"}), now))?;
            g.discard_policy_reservation(&hold.machine, &hold.ref_id)
        });
        match released {
            Ok(Some(_)) => r.released_holds += 1,
            Ok(None) => {}
            Err(_) => r.deferred += 1,
        }
    }
    r
}

/// Rules 1-2: the practice proof. Chain reads are bounded by `budget`; a
/// row not proved by then waits for the next pass.
pub async fn run_practice(
    store: &Arc<Mutex<IndexerStore>>,
    settings: &Settings,
    facts: &AuditFacts,
    now: i64,
    lock_wait: Duration,
    budget: Duration,
) -> Report {
    let mut r = Report::default();
    if facts.missing {
        return r; // nothing on record marks anything as practice
    }
    if !facts.complete() {
        // A gap or a read error: nothing in the log can be proved this pass.
        r.deferred += 1;
        return r;
    }
    let picks = {
        let g = store.lock().unwrap();
        let Some(started) = started_at(&g, now) else {
            r.deferred += 1;
            return r;
        };
        practice_candidates(&g, settings, facts, started)
    };
    r.deferred += picks.deferred;
    let mut unprovable = picks.unprovable;
    let conflicting = picks.conflicting;

    // Network phase (no lock held), bounded as a whole. A pass in which every
    // row got its answer in time is a full pass.
    let deadline = tokio::time::Instant::now() + budget;
    let mut full = true;
    let mut verdicts = Vec::with_capacity(picks.candidates.len());
    for c in picks.candidates {
        let p =
            match tokio::time::timeout_at(deadline, presence(settings, &c.chain, &c.tx, &c.anchor))
                .await
            {
                Ok(p) => p,
                Err(_) => {
                    full = false;
                    Presence::Unknown
                }
            };
        verdicts.push((c, p));
    }

    let Some(_budget) = budget_lock(settings, lock_wait).await else {
        r.deferred += 1;
        return r;
    };

    let g = store.lock().unwrap();
    let mut rehearsal = Rehearsal {
        settings,
        store: None,
    };
    // 1. practice rows
    for (c, p) in &verdicts {
        match p {
            // After a full pass, a row nothing can ever prove is surfaced for
            // a manual check; anything else waits.
            Presence::Unknown if full && c.structural() => unprovable.push(c.unprovable(
                "no recorded block and no earlier live transaction to check the network against",
            )),
            // The chain keeps no final record and there is no canary. Nothing
            // can prove it absent, so the row is closed silently and no longer
            // tracked; its hold and spend stay; any pause behind it is lifted
            // below. Decided only after a full pass; the marker settles it.
            Presence::NeverProvable if full => match keep_practice(&g, &mut rehearsal, c, now) {
                Ok(true) => r.practice_kept += 1,
                Ok(false) => {
                    tracing::info!(op = %c.key, "0.1.1 upgrade: a practice run changed since it was checked; next pass");
                    r.deferred += 1;
                }
                Err(e) => {
                    tracing::warn!(op = %c.key, error = %e, "0.1.1 upgrade: could not stop tracking a practice run yet");
                    r.deferred += 1;
                }
            },
            Presence::Unknown | Presence::NeverProvable => r.deferred += 1,
            Presence::Present => {
                tracing::warn!(op = %c.key, "0.1.1 upgrade: a run recorded as practice is on the live network; left as recorded");
                let payload = serde_json::json!({"op": c.key, "note": "a run recorded as practice is on the live network; it was left as recorded"});
                match g.insert_event(&event(
                    &c.machine,
                    "PracticeRunFoundLive",
                    &c.key,
                    payload,
                    now,
                )) {
                    Ok(true) => r.found_live += 1,
                    Ok(false) => {}
                    Err(_) => r.deferred += 1,
                }
            }
            Presence::Absent => match close_practice(&g, &mut rehearsal, c, now) {
                Ok(true) => r.closed_practice += 1,
                Ok(false) => {
                    tracing::info!(op = %c.key, "0.1.1 upgrade: a practice run changed since it was checked; next pass");
                    r.deferred += 1;
                }
                Err(e) => {
                    tracing::warn!(op = %c.key, error = %e, "0.1.1 upgrade: could not close a practice run yet");
                    r.deferred += 1;
                }
            },
        }
    }
    for (key, machine) in &conflicting {
        let note = serde_json::json!({"op": key,
            "note": "the audit log marks this as a practice run but other records disagree; it was left as recorded"});
        if g.insert_event(&event(machine, "PracticeRunConflicting", key, note, now))
            .is_err()
        {
            r.deferred += 1;
        }
    }
    if full {
        for u in &unprovable {
            match mark_needs_check(&g, u, now) {
                Ok(true) => r.practice_needs_check += 1,
                _ => r.deferred += 1,
            }
        }
    } else {
        r.deferred += unprovable.len();
    }
    // Every practice run settled so far, this pass or an earlier one.
    let mut settled = Settled::default();
    // A kept run (no finality record) counts too: its losses left the live
    // ledger with it.
    for (k, tx) in &facts.practice {
        match (
            g.has_event_tx(&marker("PracticeRunClosed", k)),
            g.has_event_tx(&marker("PracticeRunKept", k)),
        ) {
            (Ok(true), _) | (_, Ok(true)) => {
                settled.keys.insert(k.clone());
                settled.txs.insert(tx.clone());
            }
            (Ok(false), Ok(false)) => {}
            _ => r.deferred += 1,
        }
    }

    // 2. breaker trips backed only by practice runs
    for machine in settings.machines.keys() {
        let trip = match g.latest_breaker_trip(machine) {
            Ok(Some(t)) if t.cleared_unix.is_none() => t,
            Ok(_) => continue,
            Err(_) => {
                r.deferred += 1;
                continue;
            }
        };
        let only_practice = trip_action_refs(&trip.evidence_json)
            .is_some_and(|refs| refs.iter().all(|r| settled.contains(r)));
        if !only_practice {
            continue;
        }
        let cleared = g.atomically(|g| {
            let Some(cur) = g.latest_breaker_trip(machine)? else {
                return Ok(false);
            };
            if cur.id != trip.id
                || cur.cleared_unix.is_some()
                || cur.evidence_json != trip.evidence_json
            {
                return Ok(false);
            }
            g.clear_breaker_trip(trip.id, now, FLAG)?;
            g.insert_event(&event(machine, "BreakerTripCleared", &trip.id.to_string(),
                serde_json::json!({"reason": "every loss behind this pause came from practice runs", "trip": trip.id}), now))?;
            Ok(true)
        });
        match cleared {
            Ok(true) => r.trips_cleared += 1,
            _ => r.deferred += 1,
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    const PRACTICE_GONE: &str =
        "0x1111111111111111111111111111111111111111111111111111111111111111";
    const PRACTICE_LIVE: &str =
        "0x2222222222222222222222222222222222222222222222222222222222222222";
    const PRACTICE_DOWN: &str =
        "0x3333333333333333333333333333333333333333333333333333333333333333";

    /// A live transaction logged as executed: the index canary.
    const CANARY: &str = "0x4444444444444444444444444444444444444444444444444444444444444444";

    type Hook = Arc<dyn Fn() + Send + Sync>;

    /// A Base JSON-RPC stand-in. `indexed` are the transactions its index
    /// answers for; `blocks` lists the transactions of chosen blocks (any
    /// other block exists, is final up to `finalized`, and is empty).
    #[derive(Clone)]
    struct Stub {
        indexed: Vec<String>,
        blocks: Vec<(u64, Vec<String>)>,
        /// `None`: the provider refuses the `finalized` tag with
        /// `finalized_code` (-32602: no such tag on this chain).
        finalized: Option<u64>,
        finalized_code: i64,
        /// Reading a block by number fails (HTTP 500).
        block_error: bool,
        /// Receipt lookups fail (HTTP 500).
        receipt_error: bool,
        /// Runs on every lookup of a non-canary transaction.
        on_lookup: Option<Hook>,
    }

    impl Default for Stub {
        fn default() -> Self {
            Self {
                indexed: vec![],
                blocks: vec![],
                finalized: Some(1_000_000),
                finalized_code: -32602,
                block_error: false,
                receipt_error: false,
                on_lookup: None,
            }
        }
    }

    async fn serve(stub: Stub) -> String {
        use axum::response::IntoResponse;
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(move |axum::Json(req): axum::Json<serde_json::Value>| {
                let stub = stub.clone();
                async move {
                    let ok = |result: serde_json::Value| {
                        axum::Json(
                            serde_json::json!({"jsonrpc":"2.0","id":req["id"],"result":result}),
                        )
                        .into_response()
                    };
                    let fail = axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response();
                    let p0 = req["params"][0].clone();
                    let block = |n: u64, txs: &[String]| {
                        serde_json::json!({"number": format!("0x{n:x}"),
                                "hash": format!("0x{}", "b".repeat(64)), "transactions": txs})
                    };
                    match req["method"].as_str().unwrap_or_default() {
                        "eth_chainId" => ok(serde_json::json!("0x2105")),
                        m @ ("eth_getTransactionByHash" | "eth_getTransactionReceipt") => {
                            if p0 != CANARY
                                && let Some(h) = &stub.on_lookup
                            {
                                h();
                            }
                            if m == "eth_getTransactionReceipt" && stub.receipt_error {
                                return fail;
                            }
                            if stub.indexed.iter().any(|t| p0 == *t) {
                                ok(serde_json::json!({ "hash": p0 }))
                            } else {
                                ok(serde_json::Value::Null)
                            }
                        }
                        "eth_getBlockByNumber" if p0 == "finalized" => match stub.finalized {
                            Some(f) => ok(block(f, &[])),
                            None => axum::Json(serde_json::json!({"jsonrpc":"2.0","id":req["id"],
                                    "error":{"code":stub.finalized_code,"message":"refused"}}))
                            .into_response(),
                        },
                        "eth_getBlockByNumber" => {
                            if stub.block_error {
                                return fail;
                            }
                            let n = u64::from_str_radix(
                                p0.as_str().unwrap_or("0x0").trim_start_matches("0x"),
                                16,
                            )
                            .unwrap();
                            let txs = stub
                                .blocks
                                .iter()
                                .find(|(b, _)| *b == n)
                                .map(|(_, t)| t.clone())
                                .unwrap_or_default();
                            ok(block(n, &txs))
                        }
                        _ => ok(serde_json::Value::Null),
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        // The port may have served an earlier stand-in; its pace must not carry over.
        crate::chain::pacing::forget(&url);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    async fn rpc_stub(indexed: &[&str], blocks: &[(u64, &[&str])]) -> String {
        serve(Stub {
            indexed: indexed.iter().map(|t| t.to_string()).collect(),
            blocks: blocks
                .iter()
                .map(|(b, t)| (*b, t.iter().map(|x| x.to_string()).collect()))
                .collect(),
            ..Stub::default()
        })
        .await
    }

    /// A Base stand-in that knows one transaction (plus the canary).
    async fn base_rpc(known_tx: &'static str) -> String {
        rpc_stub(&[known_tx, CANARY], &[]).await
    }

    fn canary_line(ts: i64) -> String {
        audit_line(
            "execute_action",
            "demo",
            "mainnet",
            "executed",
            serde_json::json!({ "idempotency_key": "live-canary" }),
            Some(CANARY),
            None,
            ts,
        )
    }

    fn settings(dir: &std::path::Path, base_url: &str) -> Settings {
        let toml = format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"
[rpc_urls]
base = "{base_url}"
mainnet = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
[safes.demo2]
chain = "mainnet"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#,
            db = dir.join("positions.db").display(),
            audit = dir.join("audit.jsonl").display(),
            root = env!("CARGO_MANIFEST_DIR")
        );
        let mut s: Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        // The budget lock lives in the state directory: keep it in the temp dir.
        s.state_dir = Some(dir.to_path_buf());
        s
    }

    #[allow(clippy::too_many_arguments)]
    fn audit_line(
        tool: &str,
        machine: &str,
        mode: &str,
        outcome: &str,
        params: serde_json::Value,
        tx: Option<&str>,
        error: Option<&str>,
        ts: i64,
    ) -> String {
        serde_json::json!({"timestamp_unix": ts, "tool": tool, "machine": machine, "mode": mode,
            "outcome": outcome, "params_json": params.to_string(), "confirm_token": null,
            "tx_hash": tx, "simulation_id": null, "error": error})
        .to_string()
    }

    fn op(
        id: &str,
        machine: &str,
        status: &str,
        tx: Option<&str>,
        detail: &str,
    ) -> crate::indexer::store::OperationRow {
        crate::indexer::store::OperationRow {
            id: id.into(),
            machine: machine.into(),
            kind: "execute".into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: tx.map(str::to_string),
            detail_json: detail.into(),
            created_unix: 10,
            updated_unix: 10,
        }
    }

    fn review(id: &str, target: &str) -> crate::indexer::PendingConfirmation {
        crate::indexer::PendingConfirmation {
            id: id.into(),
            machine: "demo".into(),
            call_spec_json: "{}".into(),
            summary_json: "{}".into(),
            sim_json: "{}".into(),
            reason: "r".into(),
            initiator: "agent".into(),
            created_unix: 1,
            expires_unix: 99_999_999_999,
            status: "pending".into(),
            result_json: None,
            mode: "veto_window".into(),
            resolve_after: None,
            target: target.into(),
        }
    }

    /// A legacy state directory with mixed history.
    #[tokio::test]
    async fn a_mixed_010_state_dir_upgrades_cleanly_and_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &base_rpc(PRACTICE_LIVE).await);
        let store = Arc::new(Mutex::new(
            IndexerStore::open(&s.mcp.position_index_db).unwrap(),
        ));
        {
            let g = store.lock().unwrap();
            // 1. a practice bridge the live chain never saw, with its leaks
            g.record_operation(&op(
                "dev-gone",
                "demo",
                "pending",
                Some(PRACTICE_GONE),
                "{}",
            ))
            .unwrap();
            g.insert_execution(&crate::indexer::ExecutionRow {
                idempotency_key: "dev-gone".into(),
                machine: "demo".into(),
                initiator: "agent".into(),
                sim_receipt_id: "sim".into(),
                tx_hash: Some(PRACTICE_GONE.into()),
                status: "success".into(),
                gas_used: None,
                block: None,
                decoded_events_json: "[]".into(),
                result_json: "{}".into(),
                ts_unix: 100,
                policy_json: None,
            })
            .unwrap();
            g.reserve_policy(&crate::indexer::SpendRow {
                machine: "demo".into(),
                ts_unix: 100,
                kind: "increase".into(),
                notional_raw: "5".into(),
                ref_id: "dev-gone".into(),
                recipient: None,
            })
            .unwrap();
            g.insert_bleed_observation(&crate::indexer::BleedObsRow {
                machine: "demo".into(),
                ts_unix: 100,
                ref_id: PRACTICE_GONE.into(),
                kind: "swap".into(),
                realized_loss_raw: "9".into(),
                max_allowed_loss_raw: "1".into(),
                detail_json: "{}".into(),
            })
            .unwrap();
            g.insert_breaker_trip(
                "demo",
                100,
                "bleeding",
                &trip_evidence(&[PRACTICE_GONE], "bleeding"),
                true,
            )
            .unwrap();
            g.insert_event(&crate::indexer::EventRow {
                machine: "demo".into(),
                block: 500,
                tx_hash: PRACTICE_GONE.into(),
                log_index: 0,
                kind: "Swap".into(),
                initiator: "agent".into(),
                payload_json: "{}".into(),
                ts_unix: None,
            })
            .unwrap();
            g.set_checkpoint("demo", 900).unwrap();
            // 2. a "practice" row the live chain DID see (dev endpoint was live)
            g.record_operation(&op(
                "dev-live",
                "demo",
                "executed",
                Some(PRACTICE_LIVE),
                "{}",
            ))
            .unwrap();
            // 3. a practice row on a chain whose RPC is down
            g.record_operation(&op(
                "dev-down",
                "demo2",
                "pending",
                Some(PRACTICE_DOWN),
                "{}",
            ))
            .unwrap();
            let mut down = chain_event(PRACTICE_DOWN, 600);
            down.machine = "demo2".into();
            g.insert_event(&down).unwrap();
            // 4. a legacy-downgraded send: signed, never learned whether it went out
            g.record_operation(&op(
                "lost-send",
                "demo",
                "precondition_missing",
                None,
                r#"{"kind":"swap"}"#,
            ))
            .unwrap();
            // 5. an orphaned hold from a pre-send failure
            g.record_operation(&op("orphan", "demo", "sim_failed", None, "{}"))
                .unwrap();
            g.reserve_policy(&crate::indexer::SpendRow {
                machine: "demo".into(),
                ts_unix: 300,
                kind: "increase".into(),
                notional_raw: "3".into(),
                ref_id: "orphan".into(),
                recipient: None,
            })
            .unwrap();
            // 6. a review a practice run queued
            g.insert_pending(&review("pc_dev", "dev")).unwrap();
        }
        let lines = [
            audit_line(
                "execute_action",
                "demo",
                "dev",
                "broadcast",
                serde_json::json!({"idempotency_key":"dev-gone"}),
                Some(PRACTICE_GONE),
                None,
                100,
            ),
            audit_line(
                "execute_action",
                "demo",
                "dev",
                "executed",
                serde_json::json!({"idempotency_key":"dev-live"}),
                Some(PRACTICE_LIVE),
                None,
                101,
            ),
            audit_line(
                "execute_action",
                "demo2",
                "dev",
                "broadcast",
                serde_json::json!({"idempotency_key":"dev-down"}),
                Some(PRACTICE_DOWN),
                None,
                102,
            ),
            audit_line(
                "execute_action",
                "demo",
                "mainnet",
                "signature_requested",
                serde_json::json!({"idempotency_key":"lost-send"}),
                None,
                None,
                200,
            ),
            audit_line(
                "execute_action",
                "demo",
                "mainnet",
                "errored",
                serde_json::json!({}),
                None,
                Some("send_transaction: 429"),
                201,
            ),
            // the orphan's own pre-send failure, after its hold
            errored(301),
            // legacy record of where a review was queued: this one, a practice run.
            audit_line(
                "execute_action",
                "demo",
                "dev",
                "confirmation_queued",
                serde_json::json!({"pending_id": "pc_dev", "mode": "veto_window"}),
                None,
                None,
                202,
            ),
        ];
        std::fs::write(&s.mcp.audit_log, lines.join("\n") + "\n").unwrap();

        let first = run(&store, &s, 1_000).await;
        assert_eq!(first.closed_practice, 1);
        assert_eq!(first.found_live, 1);
        assert_eq!(first.deferred, 1);
        assert_eq!(first.flagged_unresolved, 1);
        assert_eq!(first.trips_cleared, 1);
        assert_eq!(first.reviews_closed, 1);
        assert_eq!(first.released_holds, 1);
        assert!(!first.done, "a deferred row keeps the upgrade open");

        {
            let g = store.lock().unwrap();
            let gone = g.get_operation("dev-gone").unwrap().unwrap();
            assert_eq!(gone.status, crate::reliability::status::DEV_COMPLETED);
            assert!(gone.detail_json.contains("upgrade_011"), "evidence kept");
            assert!(
                g.get_execution("dev-gone").unwrap().is_none(),
                "practice result no longer answers a live key"
            );
            assert!(
                g.spends_since("demo", 0)
                    .unwrap()
                    .iter()
                    .all(|r| r.ref_id != "dev-gone" || r.kind == "release")
            );
            assert!(g.bleed_observations_since("demo", 0).unwrap().is_empty());
            assert!(
                g.latest_breaker_trip("demo")
                    .unwrap()
                    .unwrap()
                    .cleared_unix
                    .is_some()
            );
            assert_eq!(g.checkpoint("demo").unwrap(), Some(499));
            assert_eq!(
                g.get_operation("dev-live").unwrap().unwrap().status,
                "executed"
            );
            assert!(
                g.has_event_tx("upgrade_011:PracticeRunFoundLive:dev-live")
                    .unwrap()
            );
            assert_eq!(
                g.get_operation("dev-down").unwrap().unwrap().status,
                "pending"
            );
            let lost = g.get_operation("lost-send").unwrap().unwrap();
            assert_eq!(
                lost.status,
                crate::reliability::status::MANUAL_CHECK_REQUIRED
            );
            assert!(lost.detail_json.contains("superseded_status"));
            assert!(
                g.all_policy_reservations()
                    .unwrap()
                    .iter()
                    .all(|r| r.ref_id != "orphan" && r.ref_id != "dev-gone")
            );
            assert!(
                g.has_event_tx("upgrade_011:HoldReleased:orphan").unwrap(),
                "a released hold leaves a record"
            );
            assert_eq!(g.get_pending("pc_dev").unwrap().unwrap().status, "expired");
        }
        let rehearsal =
            IndexerStore::open(&crate::indexer::rehearsal_db_path(&s.mcp.position_index_db))
                .unwrap();
        assert!(
            rehearsal.get_execution("dev-gone").unwrap().is_some(),
            "moved, not lost"
        );
        assert_eq!(
            rehearsal
                .bleed_observations_for_ref(PRACTICE_GONE)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(rehearsal.events_by_tx(PRACTICE_GONE).unwrap().len(), 1);
        assert_eq!(rehearsal.all_policy_reservations().unwrap().len(), 1);

        // Idempotent: a second pass changes nothing it already settled.
        let second = run(&store, &s, 2_000).await;
        assert_eq!(
            (
                second.closed_practice,
                second.found_live,
                second.flagged_unresolved,
                second.trips_cleared,
                second.reviews_closed,
                second.released_holds
            ),
            (0, 0, 0, 0, 0, 0)
        );
        assert_eq!(second.deferred, 1);
    }

    #[tokio::test]
    async fn a_missing_audit_file_and_an_empty_ledger_finish_without_error() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), "http://127.0.0.1:1");
        let store = Arc::new(Mutex::new(
            IndexerStore::open(&s.mcp.position_index_db).unwrap(),
        ));
        {
            let g = store.lock().unwrap();
            g.record_operation(&op("h", "demo", "sim_failed", None, "{}"))
                .unwrap();
            g.reserve_policy(&hold("h", 300)).unwrap();
        }
        let r = run(&store, &s, 1_000).await;
        assert!(
            !r.done,
            "no audit log and 0.1.0 records to judge: wait for the log"
        );
        assert_eq!(r.released_holds, 0, "no audit log: nothing is released");
        assert_eq!(
            store
                .lock()
                .unwrap()
                .all_policy_reservations()
                .unwrap()
                .len(),
            1
        );
        // The log turns up (a path fixed): it is read, nothing was hidden.
        write_audit(&s, &[errored(100), errored(400)]);
        let r = run(&store, &s, 2_000).await;
        assert_eq!(r.released_holds, 1);
        assert!(r.done);
        // A fresh install: no log and nothing from before the upgrade.
        let dir2 = tempfile::tempdir().unwrap();
        let s2 = settings(dir2.path(), "http://127.0.0.1:1");
        let store2 = open(&s2);
        assert!(run(&store2, &s2, 1).await.done);
        assert_eq!(
            store2.lock().unwrap().get_flag(FLAG).unwrap().as_deref(),
            Some("done")
        );
        assert!(
            run(&store2, &s2, 2).await.done,
            "a finished upgrade is a no-op"
        );
        assert!(
            !crate::indexer::rehearsal_db_path(&s2.mcp.position_index_db).exists(),
            "nothing to move creates no practice ledger"
        );
    }

    /// A row is closed only on proof. A key with a live signature, or a
    /// ledger row naming a different transaction, is left as recorded.
    #[tokio::test]
    async fn conflicting_evidence_leaves_the_row_as_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &base_rpc(PRACTICE_LIVE).await);
        let store = Arc::new(Mutex::new(
            IndexerStore::open(&s.mcp.position_index_db).unwrap(),
        ));
        {
            let g = store.lock().unwrap();
            g.record_operation(&op("mixed", "demo", "pending", Some(PRACTICE_GONE), "{}"))
                .unwrap();
            g.record_operation(&op(
                "other-tx",
                "demo",
                "executed",
                Some(PRACTICE_DOWN),
                "{}",
            ))
            .unwrap();
        }
        let lines = [
            audit_line(
                "execute_action",
                "demo",
                "dev",
                "broadcast",
                serde_json::json!({"idempotency_key":"mixed"}),
                Some(PRACTICE_GONE),
                None,
                1,
            ),
            audit_line(
                "execute_action",
                "demo",
                "mainnet",
                "signature_requested",
                serde_json::json!({"idempotency_key":"mixed"}),
                None,
                None,
                2,
            ),
            audit_line(
                "execute_action",
                "demo",
                "mainnet",
                "broadcast",
                serde_json::json!({"idempotency_key":"mixed"}),
                Some(PRACTICE_GONE),
                None,
                3,
            ),
            audit_line(
                "execute_action",
                "demo",
                "dev",
                "broadcast",
                serde_json::json!({"idempotency_key":"other-tx"}),
                Some(PRACTICE_GONE),
                None,
                4,
            ),
        ];
        std::fs::write(&s.mcp.audit_log, lines.join("\n") + "\n").unwrap();
        let r = run(&store, &s, 10).await;
        assert_eq!(r.closed_practice, 0);
        let g = store.lock().unwrap();
        assert_eq!(g.get_operation("mixed").unwrap().unwrap().status, "pending");
        assert_eq!(
            g.get_operation("other-tx").unwrap().unwrap().status,
            "executed"
        );
    }

    /// A legacy review is closed as a practice run only
    /// when the AUDIT LOG says it was queued for a practice run; a `dev`
    /// target column alone (the column's default) is not proof.
    #[tokio::test]
    async fn only_reviews_the_audit_marks_as_practice_are_closed() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), "http://127.0.0.1:1");
        let store = Arc::new(Mutex::new(
            IndexerStore::open(&s.mcp.position_index_db).unwrap(),
        ));
        {
            let g = store.lock().unwrap();
            g.insert_pending(&review("proven", "dev")).unwrap();
            g.insert_pending(&review("unproven", "dev")).unwrap();
            g.insert_pending(&review("live-row", "mainnet")).unwrap();
            let mut stranded = review("stranded", "dev");
            stranded.status = "executing".into();
            g.insert_pending(&stranded).unwrap();
        }
        let queued = |id: &str, mode: &str| {
            audit_line(
                "execute_action",
                "demo",
                mode,
                "confirmation_queued",
                serde_json::json!({"pending_id": id}),
                None,
                None,
                1,
            )
        };
        let lines = [
            queued("proven", "dev"),
            queued("stranded", "dev"),
            queued("live-row", "dev"),
            queued("unproven", "mainnet"),
        ];
        std::fs::write(&s.mcp.audit_log, lines.join("\n") + "\n").unwrap();
        let r = run(&store, &s, 10).await;
        assert_eq!(r.reviews_closed, 2);
        let status = |id: &str| {
            store
                .lock()
                .unwrap()
                .get_pending(id)
                .unwrap()
                .unwrap()
                .status
        };
        assert_eq!(status("proven"), "expired");
        assert_eq!(
            status("stranded"),
            "expired",
            "a stranded practice review too"
        );
        assert_eq!(
            status("unproven"),
            "pending",
            "absence of evidence is not proof"
        );
        assert_eq!(
            status("live-row"),
            "pending",
            "records disagree: left alone"
        );
        assert_eq!(run(&store, &s, 11).await.reviews_closed, 0);
    }

    fn practice_broadcast(key: &str, machine: &str, tx: &str, ts: i64) -> String {
        audit_line(
            "execute_action",
            machine,
            "dev",
            "broadcast",
            serde_json::json!({ "idempotency_key": key }),
            Some(tx),
            None,
            ts,
        )
    }

    fn write_audit(s: &Settings, lines: &[String]) {
        std::fs::write(&s.mcp.audit_log, lines.join("\n") + "\n").unwrap();
    }

    fn open(s: &Settings) -> Arc<Mutex<IndexerStore>> {
        Arc::new(Mutex::new(
            IndexerStore::open(&s.mcp.position_index_db).unwrap(),
        ))
    }

    /// A practice bridge's `bridge:<key>:sent` marker sits at block 0.
    /// Closing it must not drag the event checkpoint back to genesis.
    #[tokio::test]
    async fn closing_a_practice_bridge_never_rewinds_the_checkpoint_to_genesis() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &base_rpc(PRACTICE_LIVE).await);
        let store = open(&s);
        {
            let g = store.lock().unwrap();
            g.record_operation(&op(
                "dev-bridge",
                "demo",
                "pending",
                Some(PRACTICE_GONE),
                "{}",
            ))
            .unwrap();
            g.insert_event(&crate::indexer::EventRow {
                machine: "demo".into(),
                block: 0,
                tx_hash: "bridge:dev-bridge:sent".into(),
                log_index: 0,
                kind: "BridgeSent".into(),
                initiator: "agent".into(),
                payload_json: "{}".into(),
                ts_unix: Some(100),
            })
            .unwrap();
            g.set_checkpoint("demo", 900).unwrap();
        }
        write_audit(
            &s,
            &[
                canary_line(90),
                practice_broadcast("dev-bridge", "demo", PRACTICE_GONE, 100),
            ],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!(r.closed_practice, 1);
        let g = store.lock().unwrap();
        assert!(!g.has_event_tx("bridge:dev-bridge:sent").unwrap(), "moved");
        assert_eq!(
            g.checkpoint("demo").unwrap(),
            Some(900),
            "a block-0 marker is not a chain event: the checkpoint stays"
        );
    }

    fn trip_evidence(refs: &[&str], reason: &str) -> String {
        serde_json::json!({
            "reason": reason,
            "trigger": "strikes",
            "window_s": 86_400,
            "actions": refs.iter().map(|r| serde_json::json!({
                "ts_unix": 100, "ref_id": r, "kind": "swap",
                "realized_loss_raw": "0x9", "max_allowed_loss_raw": "0x1",
            })).collect::<Vec<_>>(),
            "total_window_loss_raw": "9",
        })
        .to_string()
    }

    /// A trip is lifted only when EVERY action behind it
    /// (`actions[].ref_id`, a tx hash or an idempotency key) is a closed
    /// practice run; a hash merely mentioned elsewhere proves nothing.
    #[tokio::test]
    async fn a_breaker_trip_clears_only_when_every_action_is_a_closed_practice_run() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &base_rpc(PRACTICE_LIVE).await);
        let store = open(&s);
        {
            let g = store.lock().unwrap();
            g.record_operation(&op("dev-a", "demo", "pending", Some(PRACTICE_GONE), "{}"))
                .unwrap();
            g.record_operation(&op("dev-b", "demo2", "pending", Some(PRACTICE_DOWN), "{}"))
                .unwrap();
            // demo: one action by tx hash, one by idempotency key; both practice.
            g.insert_breaker_trip(
                "demo",
                100,
                "bleeding",
                &trip_evidence(&[PRACTICE_GONE, "dev-a"], "bleeding"),
                true,
            )
            .unwrap();
            // demo2: the action is a live key; the practice hash is only in the text.
            g.insert_breaker_trip(
                "demo2",
                100,
                "bleeding",
                &trip_evidence(&["live-key"], &format!("see {PRACTICE_GONE}")),
                true,
            )
            .unwrap();
        }
        write_audit(
            &s,
            &[
                canary_line(90),
                practice_broadcast("dev-a", "demo", PRACTICE_GONE, 100),
            ],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!(r.closed_practice, 1);
        assert_eq!(r.trips_cleared, 1);
        let g = store.lock().unwrap();
        assert!(
            g.latest_breaker_trip("demo")
                .unwrap()
                .unwrap()
                .cleared_unix
                .is_some()
        );
        assert!(
            g.latest_breaker_trip("demo2")
                .unwrap()
                .unwrap()
                .cleared_unix
                .is_none(),
            "a live action keeps the pause"
        );
    }

    fn hold(ref_id: &str, ts: i64) -> SpendRow {
        SpendRow {
            machine: "demo".into(),
            ts_unix: ts,
            kind: "increase".into(),
            notional_raw: "3".into(),
            ref_id: ref_id.into(),
            recipient: None,
        }
    }

    fn errored(ts: i64) -> String {
        audit_line(
            "execute_action",
            "demo",
            "mainnet",
            "errored",
            serde_json::json!({}),
            None,
            Some("simulation failed"),
            ts,
        )
    }

    /// A legacy hold is released only when the audit log covers its
    /// whole window (so a signature after it would be on record) and no
    /// send was ever probed for it.
    #[tokio::test]
    async fn a_hold_is_released_only_when_the_audit_covers_it_and_no_send_was_probed() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), "http://127.0.0.1:1");
        let store = open(&s);
        {
            let g = store.lock().unwrap();
            for (key, ts, detail) in [
                ("covered", 300, "{}"),
                ("before-audit", 50, "{}"),
                ("after-audit", 500, "{}"),
                (
                    "probed",
                    300,
                    r#"{"broadcast_probe":{"from":"0x5aFE00000000000000000000000000000000A001","chain":"base","nonce":7}}"#,
                ),
            ] {
                g.record_operation(&op(key, "demo", "sim_failed", None, detail))
                    .unwrap();
                g.reserve_policy(&hold(key, ts)).unwrap();
            }
        }
        write_audit(&s, &[errored(100), errored(400)]);
        let r = run(&store, &s, 1_000).await;
        assert_eq!(r.released_holds, 1);
        let left: Vec<String> = store
            .lock()
            .unwrap()
            .all_policy_reservations()
            .unwrap()
            .into_iter()
            .map(|h| h.ref_id)
            .collect();
        assert!(!left.contains(&"covered".to_string()));
        for kept in ["before-audit", "after-audit", "probed"] {
            assert!(left.contains(&kept.to_string()), "{kept} kept");
        }

        // No audit log at all: nothing proves the hold was never used.
        let dir2 = tempfile::tempdir().unwrap();
        let s2 = settings(dir2.path(), "http://127.0.0.1:1");
        let store2 = open(&s2);
        {
            let g = store2.lock().unwrap();
            g.record_operation(&op("k", "demo", "sim_failed", None, "{}"))
                .unwrap();
            g.reserve_policy(&hold("k", 300)).unwrap();
        }
        assert_eq!(run(&store2, &s2, 1_000).await.released_holds, 0);
        assert_eq!(
            store2
                .lock()
                .unwrap()
                .all_policy_reservations()
                .unwrap()
                .len(),
            1
        );
    }

    /// The first pass records when the upgrade started; while it keeps
    /// re-running, rules 3-5 touch only rows older than that, never what a
    /// newer version wrote since.
    #[tokio::test]
    async fn later_passes_touch_only_rows_older_than_the_first_pass() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), "http://127.0.0.1:1");
        let store = open(&s);
        {
            let g = store.lock().unwrap();
            g.record_operation(&op(
                "dev-down",
                "demo2",
                "pending",
                Some(PRACTICE_DOWN),
                "{}",
            ))
            .unwrap();
            let mut down = chain_event(PRACTICE_DOWN, 600);
            down.machine = "demo2".into();
            g.insert_event(&down).unwrap();
        }
        let mut lines = vec![practice_broadcast("dev-down", "demo2", PRACTICE_DOWN, 100)];
        write_audit(&s, &lines);
        let first = run(&store, &s, 1_000).await;
        assert!(!first.done, "the unreachable chain keeps the upgrade open");
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_flag(STARTED_FLAG)
                .unwrap()
                .as_deref(),
            Some("1000")
        );

        // A newer version then writes rows that look like legacy leftovers.
        {
            let g = store.lock().unwrap();
            let mut lost = op("new-lost", "demo", "precondition_missing", None, "{}");
            lost.created_unix = 1_500;
            lost.updated_unix = 1_500;
            g.record_operation(&lost).unwrap();
            let mut failed = op("new-hold", "demo", "sim_failed", None, "{}");
            failed.created_unix = 1_500;
            failed.updated_unix = 1_500;
            g.record_operation(&failed).unwrap();
            g.reserve_policy(&hold("new-hold", 1_500)).unwrap();
            let mut practice = review("new-dev", "dev");
            practice.created_unix = 1_500;
            g.insert_pending(&practice).unwrap();
        }
        lines.extend([
            audit_line(
                "execute_action",
                "demo",
                "mainnet",
                "signature_requested",
                serde_json::json!({"idempotency_key": "new-lost"}),
                None,
                None,
                1_500,
            ),
            audit_line(
                "execute_action",
                "demo",
                "dev",
                "confirmation_queued",
                serde_json::json!({"pending_id": "new-dev"}),
                None,
                None,
                1_500,
            ),
            errored(1_600),
        ]);
        write_audit(&s, &lines);
        let second = run(&store, &s, 2_000).await;
        assert_eq!(
            (
                second.flagged_unresolved,
                second.released_holds,
                second.reviews_closed
            ),
            (0, 0, 0)
        );
        let g = store.lock().unwrap();
        assert_eq!(
            g.get_operation("new-lost").unwrap().unwrap().status,
            "precondition_missing"
        );
        assert_eq!(g.all_policy_reservations().unwrap().len(), 1);
        assert_eq!(g.get_pending("new-dev").unwrap().unwrap().status, "pending");
        assert_eq!(
            g.get_flag(STARTED_FLAG).unwrap().as_deref(),
            Some("1000"),
            "the start time is recorded once"
        );
    }

    /// A provider with a pruned transaction index answers "no such
    /// transaction" for one it holds. When the block is known, the block
    /// itself is read; a practice run found there is live.
    #[tokio::test]
    async fn a_pruned_index_is_not_absence_when_the_block_shows_the_transaction() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &rpc_stub(&[], &[(500, &[PRACTICE_GONE])]).await);
        let store = open(&s);
        {
            let g = store.lock().unwrap();
            g.record_operation(&op("dev-k", "demo", "pending", Some(PRACTICE_GONE), "{}"))
                .unwrap();
            g.insert_event(&crate::indexer::EventRow {
                machine: "demo".into(),
                block: 500,
                tx_hash: PRACTICE_GONE.into(),
                log_index: 0,
                kind: "Swap".into(),
                initiator: "agent".into(),
                payload_json: "{}".into(),
                ts_unix: None,
            })
            .unwrap();
        }
        write_audit(
            &s,
            &[practice_broadcast("dev-k", "demo", PRACTICE_GONE, 100)],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!((r.closed_practice, r.found_live), (0, 1));
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_operation("dev-k")
                .unwrap()
                .unwrap()
                .status,
            "pending"
        );
    }

    /// With no known block, "absent" needs a canary: a live transaction
    /// from before the practice run that the same provider still finds. No
    /// canary, or a canary it cannot find, proves nothing.
    #[tokio::test]
    async fn without_a_block_absence_needs_a_canary_the_provider_still_finds() {
        // (indexed, canary logged, closed, deferred, needs a manual check)
        for (indexed, with_canary, closed, deferred, needs_check) in [
            (&[CANARY][..], false, 0usize, 0usize, 1usize), // never provable
            (&[][..], true, 0, 1, 0),                       // may be provable later
            (&[CANARY][..], true, 1, 0, 0),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let s = settings(dir.path(), &rpc_stub(indexed, &[]).await);
            let store = open(&s);
            store
                .lock()
                .unwrap()
                .record_operation(&op("dev-k", "demo", "pending", Some(PRACTICE_GONE), "{}"))
                .unwrap();
            let mut lines = vec![practice_broadcast("dev-k", "demo", PRACTICE_GONE, 100)];
            if with_canary {
                lines.insert(0, canary_line(90));
            }
            write_audit(&s, &lines);
            let r = run(&store, &s, 1_000).await;
            assert_eq!(
                r.closed_practice, closed,
                "indexed={indexed:?} canary={with_canary}"
            );
            assert_eq!(r.deferred, deferred);
            assert_eq!(r.practice_needs_check, needs_check);
        }
    }

    fn chain_event(tx: &str, block: u64) -> crate::indexer::EventRow {
        crate::indexer::EventRow {
            machine: "demo".into(),
            block,
            tx_hash: tx.into(),
            log_index: 0,
            kind: "Swap".into(),
            initiator: "agent".into(),
            payload_json: "{}".into(),
            ts_unix: None,
        }
    }

    fn bridge_marker(key: &str) -> crate::indexer::EventRow {
        crate::indexer::EventRow {
            machine: "demo".into(),
            block: 0,
            tx_hash: format!("bridge:{key}:sent"),
            log_index: 0,
            kind: "BridgeSent".into(),
            initiator: "agent".into(),
            payload_json: "{}".into(),
            ts_unix: Some(100),
        }
    }

    /// A practice row on `demo` with its event at block 500, the audit line
    /// that marks it and a canary: provable unless something says otherwise.
    fn seed_practice(store: &Arc<Mutex<IndexerStore>>, key: &str, tx: &str) {
        let g = store.lock().unwrap();
        g.record_operation(&op(key, "demo", "pending", Some(tx), "{}"))
            .unwrap();
        g.insert_event(&chain_event(tx, 500)).unwrap();
    }

    const MIXED_LOWER: &str = "0xabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcd";
    const MIXED_UPPER: &str = "0xABCDEFABCDEFABCDEFABCDEFABCDEFABCDEFABCDEFABCDEFABCDEFABCDEFABCD";

    /// Hex case never splits one transaction in two. The
    /// audit's upper-case hash, the ledger's lower-case rows and an
    /// upper-case breaker ref all name the same practice run.
    #[tokio::test]
    async fn mixed_case_hex_names_one_transaction_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &rpc_stub(&[CANARY], &[]).await);
        let store = open(&s);
        seed_practice(&store, "dev-mixed", MIXED_LOWER);
        store
            .lock()
            .unwrap()
            .insert_breaker_trip(
                "demo",
                100,
                "bleeding",
                &trip_evidence(&[MIXED_UPPER], "b"),
                true,
            )
            .unwrap();
        write_audit(
            &s,
            &[
                canary_line(90),
                practice_broadcast("dev-mixed", "demo", MIXED_UPPER, 100),
            ],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!((r.closed_practice, r.trips_cleared), (1, 1));
        assert!(
            store
                .lock()
                .unwrap()
                .events_by_tx(MIXED_LOWER)
                .unwrap()
                .is_empty()
        );
    }

    /// Keys match exactly. Closing practice key `k` leaves
    /// live keys `k2` (a longer key) and `K` (another case) untouched: their
    /// bridge markers, holds, and a pause whose action is `K`.
    #[tokio::test]
    async fn a_key_matches_exactly_never_by_prefix_or_case() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &rpc_stub(&[CANARY], &[]).await);
        let store = open(&s);
        seed_practice(&store, "k", PRACTICE_GONE);
        {
            let g = store.lock().unwrap();
            g.insert_event(&bridge_marker("k")).unwrap();
            for live in ["k2", "K"] {
                g.record_operation(&op(live, "demo", "pending", None, "{}"))
                    .unwrap();
                g.insert_event(&bridge_marker(live)).unwrap();
                g.reserve_policy(&hold(live, 95)).unwrap();
            }
            g.insert_breaker_trip("demo", 100, "bleeding", &trip_evidence(&["K"], "b"), true)
                .unwrap();
        }
        write_audit(
            &s,
            &[
                canary_line(90),
                practice_broadcast("k", "demo", PRACTICE_GONE, 100),
            ],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!(
            (r.closed_practice, r.trips_cleared, r.released_holds),
            (1, 0, 0)
        );
        let g = store.lock().unwrap();
        assert!(!g.has_event_tx("bridge:k:sent").unwrap());
        assert!(g.has_event_tx("bridge:k2:sent").unwrap());
        assert!(g.has_event_tx("bridge:K:sent").unwrap());
        assert_eq!(g.all_policy_reservations().unwrap().len(), 2);
        assert!(
            g.latest_breaker_trip("demo")
                .unwrap()
                .unwrap()
                .cleared_unix
                .is_none()
        );
    }

    /// Only the parsed `tx_hash` field of a line counts. A
    /// live line naming the practice tx (under another key) contradicts it;
    /// a hash in an error's free text proves nothing about any row.
    #[tokio::test]
    async fn a_hash_in_free_text_or_under_another_key_proves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &rpc_stub(&[CANARY], &[]).await);
        let store = open(&s);
        seed_practice(&store, "a", PRACTICE_GONE);
        store
            .lock()
            .unwrap()
            .record_operation(&op("c", "demo", "pending", Some(PRACTICE_DOWN), "{}"))
            .unwrap();
        let live_same_tx = audit_line(
            "execute_action",
            "demo",
            "mainnet",
            "executed",
            serde_json::json!({"idempotency_key": "b"}),
            Some(PRACTICE_GONE),
            None,
            101,
        );
        let free_text = audit_line(
            "execute_action",
            "demo",
            "mainnet",
            "errored",
            serde_json::json!({"idempotency_key": "c"}),
            None,
            Some(&format!("practice copy saw {PRACTICE_DOWN}")),
            102,
        );
        write_audit(
            &s,
            &[
                canary_line(90),
                practice_broadcast("a", "demo", PRACTICE_GONE, 100),
                live_same_tx,
                free_text,
            ],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!(r.closed_practice, 0);
        let g = store.lock().unwrap();
        assert_eq!(g.get_operation("a").unwrap().unwrap().status, "pending");
        assert_eq!(g.get_operation("c").unwrap().unwrap().status, "pending");
        assert!(!g.has_event_tx("upgrade_011:PracticeRunClosed:c").unwrap());
    }

    /// One unreadable line is a gap in the record; nothing
    /// is proved from a log with a gap and the upgrade stays open.
    #[tokio::test]
    async fn a_gap_in_the_audit_log_proves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &rpc_stub(&[CANARY], &[]).await);
        let store = open(&s);
        seed_practice(&store, "dev-k", PRACTICE_GONE);
        {
            let g = store.lock().unwrap();
            g.record_operation(&op("orphan", "demo", "sim_failed", None, "{}"))
                .unwrap();
            g.reserve_policy(&hold("orphan", 300)).unwrap();
        }
        write_audit(
            &s,
            &[
                canary_line(90),
                practice_broadcast("dev-k", "demo", PRACTICE_GONE, 100),
                "{\"timestamp_unix\": 200, \"tool\": \"execute_act".to_string(),
                errored(400),
            ],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!((r.closed_practice, r.released_holds), (0, 0));
        assert!(!r.done);
    }

    /// An audit log that exists but cannot be read never
    /// lets the upgrade finish.
    #[tokio::test]
    async fn an_unreadable_audit_log_never_finishes_the_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), "http://127.0.0.1:1");
        std::fs::create_dir_all(&s.mcp.audit_log).unwrap(); // a directory, not a log
        let store = open(&s);
        let r = run(&store, &s, 1_000).await;
        assert!(!r.done);
        assert_ne!(
            store.lock().unwrap().get_flag(FLAG).unwrap().as_deref(),
            Some("done")
        );
    }

    /// A row judged during the proof is closed only if it is
    /// still the same row when written (compare-and-set). Here a reconcile
    /// settles it while the chain is being asked.
    #[tokio::test]
    async fn a_practice_row_that_changes_during_the_proof_is_left_as_it_now_is() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = settings(dir.path(), "http://127.0.0.1:1");
        let store = open(&s);
        let hook_store = store.clone();
        let hook: Hook = Arc::new(move || {
            let g = hook_store.lock().unwrap();
            if let Some(mut o) = g.get_operation("dev-k").unwrap()
                && o.status == "pending"
            {
                o.status = "executed".into();
                o.updated_unix = 999;
                g.record_operation(&o).unwrap();
            }
        });
        let url = serve(Stub {
            indexed: vec![CANARY.into()],
            on_lookup: Some(hook),
            ..Stub::default()
        })
        .await;
        s.rpc_urls.insert("base".into(), url.as_str().into());
        seed_practice(&store, "dev-k", PRACTICE_GONE);
        write_audit(
            &s,
            &[
                canary_line(90),
                practice_broadcast("dev-k", "demo", PRACTICE_GONE, 100),
            ],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!(r.closed_practice, 0);
        assert!(!r.done);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_operation("dev-k")
                .unwrap()
                .unwrap()
                .status,
            "executed"
        );
    }

    /// A signature line without a time cannot be placed
    /// before the hold, so it counts as after it: the hold stays.
    #[tokio::test]
    async fn an_undated_signature_keeps_its_hold() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), "http://127.0.0.1:1");
        let store = open(&s);
        {
            let g = store.lock().unwrap();
            g.record_operation(&op("h", "demo", "sim_failed", None, "{}"))
                .unwrap();
            g.reserve_policy(&hold("h", 300)).unwrap();
        }
        let undated = serde_json::json!({"tool": "execute_action", "machine": "demo",
            "mode": "mainnet", "outcome": "signature_requested",
            "params_json": serde_json::json!({"idempotency_key": "h"}).to_string()})
        .to_string();
        let refusal = audit_line(
            "execute_action",
            "demo",
            "mainnet",
            "refused",
            serde_json::json!({}),
            None,
            Some("refused. NOTHING WAS SENT."),
            350,
        );
        write_audit(&s, &[errored(100), undated, refusal, errored(400)]);
        let r = run(&store, &s, 1_000).await;
        assert_eq!(r.released_holds, 0);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .all_policy_reservations()
                .unwrap()
                .len(),
            1
        );
    }

    async fn close_count(stubs: Vec<Stub>) -> Report {
        let dir = tempfile::tempdir().unwrap();
        let mut s = settings(dir.path(), "http://127.0.0.1:1");
        let mut urls = Vec::new();
        for st in stubs {
            urls.push(serve(st).await);
        }
        s.rpc_urls
            .insert("base".into(), crate::settings::Endpoints::Many(urls));
        let store = open(&s);
        seed_practice(&store, "dev-k", PRACTICE_GONE);
        write_audit(
            &s,
            &[practice_broadcast("dev-k", "demo", PRACTICE_GONE, 100)],
        );
        run(&store, &s, 1_000).await
    }

    /// Absence is positive evidence from every endpoint:
    /// the recorded block, final, read with its hash and without the
    /// transaction. A block read error, a block past the final head, or one
    /// endpoint that sees it or fails, and nothing changes.
    #[tokio::test]
    async fn absence_needs_a_final_block_read_on_every_endpoint() {
        let good = Stub::default();
        let r = close_count(vec![good.clone(), good.clone()]).await;
        assert_eq!(r.closed_practice, 1, "positive proof everywhere closes");

        let r = close_count(vec![Stub {
            block_error: true,
            ..Stub::default()
        }])
        .await;
        assert_eq!((r.closed_practice, r.deferred), (0, 1), "block read error");

        let r = close_count(vec![Stub {
            finalized: Some(400),
            ..Stub::default()
        }])
        .await;
        assert_eq!(
            (r.closed_practice, r.deferred),
            (0, 1),
            "block 500 is not final yet"
        );

        // A chain with no finality record never proves absence by its block.
        // Without a canary the upgrade stops tracking the row and keeps its
        // accounting: no close, and the upgrade can finish.
        let r = close_count(vec![Stub {
            finalized: None,
            ..Stub::default()
        }])
        .await;
        assert_eq!(
            (
                r.closed_practice,
                r.practice_needs_check,
                r.practice_kept,
                r.deferred
            ),
            (0, 0, 1, 0),
            "a chain without a finality tag is never proved absent"
        );
        assert!(r.done);

        let r = close_count(vec![Stub {
            receipt_error: true,
            ..Stub::default()
        }])
        .await;
        assert_eq!(
            (r.closed_practice, r.deferred),
            (0, 1),
            "a failed read is not absence"
        );

        let sees_it = Stub {
            indexed: vec![PRACTICE_GONE.into()],
            ..Stub::default()
        };
        let r = close_count(vec![good.clone(), sees_it]).await;
        assert_eq!(
            (r.closed_practice, r.found_live),
            (0, 1),
            "one endpoint disagrees"
        );

        let r = close_count(vec![
            good,
            Stub {
                block_error: true,
                ..Stub::default()
            },
        ])
        .await;
        assert_eq!(
            (r.closed_practice, r.deferred),
            (0, 1),
            "one endpoint fails"
        );
    }

    /// An endpoint that accepts connections and never answers.
    async fn hanging_rpc() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        // The port may have served an earlier stand-in; its pace must not carry over.
        crate::chain::pacing::forget(&url);
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = listener.accept().await {
                held.push(sock);
            }
        });
        url
    }

    /// Boot runs only the network-free rules (3-5). With a provider
    /// that never answers, boot still returns at once; the practice row
    /// waits for the background proof.
    #[tokio::test]
    async fn boot_runs_only_the_network_free_rules_and_never_waits_on_the_network() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &hanging_rpc().await);
        let store = open(&s);
        seed_practice(&store, "dev-k", PRACTICE_GONE);
        {
            let g = store.lock().unwrap();
            g.record_operation(&op("lost-send", "demo", "precondition_missing", None, "{}"))
                .unwrap();
            g.record_operation(&op("orphan", "demo", "sim_failed", None, "{}"))
                .unwrap();
            g.reserve_policy(&hold("orphan", 300)).unwrap();
        }
        write_audit(
            &s,
            &[
                canary_line(90),
                practice_broadcast("dev-k", "demo", PRACTICE_GONE, 100),
                audit_line(
                    "execute_action",
                    "demo",
                    "mainnet",
                    "signature_requested",
                    serde_json::json!({"idempotency_key": "lost-send"}),
                    None,
                    None,
                    200,
                ),
                errored(201),
                errored(400),
            ],
        );
        let reader = tokio::time::timeout(Duration::from_secs(5), boot(&store, &s, 1_000))
            .await
            .expect("boot never waits on the network");
        assert!(reader.facts().practice.contains_key("dev-k"));
        let g = store.lock().unwrap();
        assert_eq!(
            g.get_operation("lost-send").unwrap().unwrap().status,
            crate::reliability::status::MANUAL_CHECK_REQUIRED
        );
        assert!(
            g.all_policy_reservations().unwrap().is_empty(),
            "orphan released"
        );
        assert_eq!(g.get_operation("dev-k").unwrap().unwrap().status, "pending");
        assert_ne!(g.get_flag(FLAG).unwrap().as_deref(), Some("done"));
    }

    /// One proof pass is bounded by its budget; what it could not prove
    /// in time waits for the next pass.
    #[tokio::test]
    async fn a_proof_pass_is_bounded_by_its_budget() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &hanging_rpc().await);
        let store = open(&s);
        seed_practice(&store, "dev-k", PRACTICE_GONE);
        write_audit(
            &s,
            &[
                canary_line(90),
                practice_broadcast("dev-k", "demo", PRACTICE_GONE, 100),
            ],
        );
        let facts = read_audit(&s.mcp.audit_log);
        let r = tokio::time::timeout(
            Duration::from_secs(5),
            run_practice(
                &store,
                &s,
                &facts,
                1_000,
                Duration::ZERO,
                Duration::from_millis(300),
            ),
        )
        .await
        .expect("the pass ends at its budget");
        assert_eq!((r.closed_practice, r.deferred), (0, 1));
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_operation("dev-k")
                .unwrap()
                .unwrap()
                .status,
            "pending",
            "a pass that ran out of time is not a full pass"
        );
    }

    fn signed_line(key: &str, ts: i64) -> String {
        audit_line(
            "execute_action",
            "demo",
            "mainnet",
            "signature_requested",
            serde_json::json!({ "idempotency_key": key }),
            None,
            None,
            ts,
        )
    }

    /// An operation a newer version has already attempted (it has an
    /// `operation_attempts` row) is judged by that version's own bookkeeping:
    /// rule 4 never re-flags it. Rule 5 tells newer holds by their time: a hold
    /// a newer attempt created or reused is dated after the upgrade started and
    /// stays; a legacy orphan stays an orphan whatever failed later. Statuses
    /// the newer version settles itself (`cancelled`, `not_on_chain`) are never
    /// in rule 4's repair list.
    #[tokio::test]
    async fn keys_0_1_1_already_attempted_are_left_to_0_1_1() {
        use crate::reliability::status as st;
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), "http://127.0.0.1:1");
        let store = open(&s);
        {
            let g = store.lock().unwrap();
            for (key, status) in [
                ("lost-plain", st::PRECONDITION_MISSING),
                ("lost-attempted", st::PRECONDITION_MISSING),
                ("lost-cancelled", st::CANCELLED),
                ("lost-not-on-chain", st::NOT_ON_CHAIN),
            ] {
                g.record_operation(&op(key, "demo", status, None, "{}"))
                    .unwrap();
            }
            g.record_attempt("lost-attempted", 1_500, st::SEND_UNCONFIRMED, None, None)
                .unwrap();
            for key in ["held-plain", "held-attempted", "held-reused"] {
                g.record_operation(&op(key, "demo", st::SIM_FAILED, None, "{}"))
                    .unwrap();
                g.reserve_policy(&hold(key, 300)).unwrap();
            }
            // A newer attempt that failed before any hold: the legacy hold
            // is still an orphan.
            g.record_attempt("held-attempted", 1_500, st::SIM_FAILED, None, None)
                .unwrap();
            // A newer retry of identical intent reused the hold: its time
            // moved past the upgrade's start, so it belongs to the newer version.
            assert_eq!(
                g.reserve_or_reuse_policy(&hold("held-reused", 1_500))
                    .unwrap(),
                crate::indexer::store::Hold::Reused
            );
            g.record_attempt("held-reused", 1_500, st::SIM_FAILED, None, None)
                .unwrap();
        }
        write_audit(
            &s,
            &[
                errored(100),
                signed_line("lost-plain", 150),
                signed_line("lost-attempted", 160),
                signed_line("lost-cancelled", 170),
                signed_line("lost-not-on-chain", 180),
                errored(400),
            ],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!((r.flagged_unresolved, r.released_holds), (1, 2));
        let g = store.lock().unwrap();
        let status = |k: &str| g.get_operation(k).unwrap().unwrap().status;
        assert_eq!(status("lost-plain"), st::MANUAL_CHECK_REQUIRED);
        assert_eq!(status("lost-attempted"), st::PRECONDITION_MISSING);
        assert_eq!(status("lost-cancelled"), st::CANCELLED);
        assert_eq!(status("lost-not-on-chain"), st::NOT_ON_CHAIN);
        let left: Vec<String> = g
            .all_policy_reservations()
            .unwrap()
            .into_iter()
            .map(|h| h.ref_id)
            .collect();
        assert_eq!(left, ["held-reused"]);
    }

    /// The audit log is read incrementally: only appended, complete
    /// lines; a line still being written waits; a shorter file proves nothing.
    #[test]
    fn the_audit_log_is_read_incrementally() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        std::fs::write(&path, signed_line("k1", 1) + "\n").unwrap();
        let mut reader = AuditReader::new(&path);
        reader.refresh();
        assert!(reader.facts().signed.contains_key("k1"));

        let line2 = signed_line("k2", 2);
        let (head, tail) = line2.split_at(20);
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(head.as_bytes()).unwrap();
        reader.refresh();
        assert!(
            !reader.facts().signed.contains_key("k2"),
            "half a line waits"
        );
        assert_eq!(reader.facts().gaps, 0);
        f.write_all(format!("{tail}\n").as_bytes()).unwrap();
        reader.refresh();
        assert!(reader.facts().signed.contains_key("k2"));
        assert_eq!(reader.facts().signed["k1"].len(), 1, "nothing read twice");

        // A shorter log was rewritten: what it said is kept, and nothing is
        // proved from it any more.
        std::fs::write(&path, signed_line("k3", 3) + "\n").unwrap();
        reader.refresh();
        assert!(reader.facts().signed.contains_key("k1"));
        assert!(!reader.facts().complete());
    }

    /// A read error while choosing practice rows is counted
    /// as deferred, so the upgrade cannot record done over an unchecked row.
    #[tokio::test]
    async fn a_read_error_while_choosing_practice_rows_keeps_the_upgrade_open() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &rpc_stub(&[CANARY], &[]).await);
        let store = open(&s);
        seed_practice(&store, "dev-k", PRACTICE_GONE);
        store
            .lock()
            .unwrap()
            .exec_for_test("DROP TABLE executions")
            .unwrap();
        write_audit(
            &s,
            &[
                canary_line(90),
                practice_broadcast("dev-k", "demo", PRACTICE_GONE, 100),
            ],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!(r.closed_practice, 0);
        assert!(r.deferred >= 1);
        assert!(!r.done);
    }

    /// After a full pass, a practice row
    /// that can never be proved (no block, no canary, or its machine is no
    /// longer configured) needs a manual check. Its hold and its pause stay;
    /// the upgrade then records done.
    #[tokio::test]
    async fn an_unprovable_practice_row_needs_a_manual_check_and_the_upgrade_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &rpc_stub(&[], &[]).await);
        let store = open(&s);
        {
            let g = store.lock().unwrap();
            g.record_operation(&op("dev-k", "demo", "pending", Some(PRACTICE_GONE), "{}"))
                .unwrap();
            g.reserve_policy(&hold("dev-k", 100)).unwrap();
            g.insert_breaker_trip(
                "demo",
                100,
                "bleeding",
                &trip_evidence(&[PRACTICE_GONE], "b"),
                true,
            )
            .unwrap();
            g.record_operation(&op(
                "dev-ghost",
                "ghost",
                "pending",
                Some(PRACTICE_DOWN),
                "{}",
            ))
            .unwrap();
        }
        write_audit(
            &s,
            &[
                practice_broadcast("dev-k", "demo", PRACTICE_GONE, 100),
                practice_broadcast("dev-ghost", "ghost", PRACTICE_DOWN, 101),
            ],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!(
            (r.closed_practice, r.practice_needs_check, r.deferred),
            (0, 2, 0)
        );
        assert!(r.done);
        let g = store.lock().unwrap();
        for key in ["dev-k", "dev-ghost"] {
            let o = g.get_operation(key).unwrap().unwrap();
            assert_eq!(o.status, crate::reliability::status::MANUAL_CHECK_REQUIRED);
            assert!(o.detail_json.contains("superseded_status"));
            assert!(
                g.has_event_tx(&format!("upgrade_011:PracticeRunNeedsCheck:{key}"))
                    .unwrap()
            );
        }
        assert_eq!(g.all_policy_reservations().unwrap().len(), 1, "hold kept");
        assert!(
            g.latest_breaker_trip("demo")
                .unwrap()
                .unwrap()
                .cleared_unix
                .is_none()
        );
    }

    /// Only lines written before this boot can be a gap. A malformed line a
    /// newer version writes later never blocks the upgrade.
    #[test]
    fn a_malformed_line_written_after_boot_is_not_a_gap() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        std::fs::write(&path, signed_line("k1", 1) + "\n").unwrap();
        let mut reader = AuditReader::new(&path);
        reader.refresh();
        reader.seal();
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(b"{\"timestamp_unix\": 5, \"tool\n").unwrap();
        f.write_all((signed_line("k2", 6) + "\n").as_bytes())
            .unwrap();
        reader.refresh();
        assert_eq!(reader.facts().gaps, 0);
        assert!(reader.facts().complete());
        assert!(reader.facts().signed.contains_key("k2"));
    }

    /// When a canary exists it is required as well as the
    /// block (a fork block number read on the live chain proves little).
    #[tokio::test]
    async fn with_a_canary_the_block_alone_is_not_enough() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &rpc_stub(&[], &[]).await); // canary not found
        let store = open(&s);
        seed_practice(&store, "dev-k", PRACTICE_GONE);
        write_audit(
            &s,
            &[
                canary_line(90),
                practice_broadcast("dev-k", "demo", PRACTICE_GONE, 100),
            ],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!((r.closed_practice, r.deferred), (0, 1));
    }

    /// Only "no such method / bad params" means the chain has
    /// no finality tag. Any other refusal (a rate limit) is "can't check".
    #[tokio::test]
    async fn only_the_typed_no_such_tag_refusals_mean_no_finality() {
        // Any other error is "could not check": the row waits.
        let r = close_count(vec![Stub {
            finalized: None,
            finalized_code: -32005,
            ..Stub::default()
        }])
        .await;
        assert_eq!(
            (
                r.closed_practice,
                r.practice_needs_check,
                r.practice_kept,
                r.deferred
            ),
            (0, 0, 0, 1)
        );
        // -32602 (no such tag) and -32601 (no such method): this chain keeps
        // no finality record. With no canary nothing proves absence: the row
        // is no longer tracked, its accounting stays, and the upgrade
        // finishes.
        for code in [-32602, -32601] {
            let r = close_count(vec![Stub {
                finalized: None,
                finalized_code: code,
                ..Stub::default()
            }])
            .await;
            assert_eq!(
                (
                    r.closed_practice,
                    r.practice_needs_check,
                    r.practice_kept,
                    r.deferred
                ),
                (0, 0, 1, 0),
                "code {code}"
            );
            assert!(r.done, "code {code}");
        }
    }

    /// On a chain with no finality record, the canary
    /// still proves absence (every endpoint answers null for the run and
    /// still finds the older live transaction). A missing canary proves
    /// nothing: the row waits. A row with neither proof is closed silently;
    /// its hold and spend stay, any pause backed only by it is lifted, and
    /// the marker settles it for later passes.
    #[tokio::test]
    async fn without_finality_the_canary_proves_absence_and_otherwise_the_row_is_kept() {
        for (indexed, closed, deferred) in [(true, 1, 0), (false, 0, 1)] {
            let dir = tempfile::tempdir().unwrap();
            let mut s = settings(dir.path(), "http://127.0.0.1:1");
            let url = serve(Stub {
                finalized: None,
                indexed: if indexed { vec![CANARY.into()] } else { vec![] },
                ..Stub::default()
            })
            .await;
            s.rpc_urls.insert("base".into(), url.as_str().into());
            let store = open(&s);
            seed_practice(&store, "dev-k", PRACTICE_GONE);
            write_audit(
                &s,
                &[
                    canary_line(90),
                    practice_broadcast("dev-k", "demo", PRACTICE_GONE, 100),
                ],
            );
            let r = run(&store, &s, 1_000).await;
            assert_eq!(
                (r.closed_practice, r.practice_kept, r.deferred),
                (closed, 0, deferred),
                "canary indexed: {indexed}"
            );
        }

        let dir = tempfile::tempdir().unwrap();
        let mut s = settings(dir.path(), "http://127.0.0.1:1");
        let url = serve(Stub {
            finalized: None,
            ..Stub::default()
        })
        .await;
        s.rpc_urls.insert("base".into(), url.as_str().into());
        let store = open(&s);
        seed_practice(&store, "dev-k", PRACTICE_GONE);
        {
            let g = store.lock().unwrap();
            g.reserve_policy(&hold("dev-k", 100)).unwrap();
            // An earlier charge under the same key (kept too).
            g.record_spend(&hold("dev-k", 90)).unwrap();
            g.insert_bleed_observation(&crate::indexer::BleedObsRow {
                machine: "demo".into(),
                ts_unix: 100,
                ref_id: PRACTICE_GONE.into(),
                kind: "swap".into(),
                realized_loss_raw: "9".into(),
                max_allowed_loss_raw: "1".into(),
                detail_json: "{}".into(),
            })
            .unwrap();
            // An escalated pause backed only by this practice run.
            g.insert_breaker_trip(
                "demo",
                100,
                "bleeding",
                &trip_evidence(&[PRACTICE_GONE], "bleeding"),
                true,
            )
            .unwrap();
        }
        write_audit(
            &s,
            &[practice_broadcast("dev-k", "demo", PRACTICE_GONE, 100)],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!((r.practice_kept, r.trips_cleared, r.done), (1, 1, true));
        {
            let g = store.lock().unwrap();
            let o = g.get_operation("dev-k").unwrap().unwrap();
            // No longer tracked or shown (closed and silent).
            assert_eq!(o.status, crate::reliability::status::DEV_COMPLETED);
            assert!(
                crate::reliability::is_closed(&o.status),
                "not listed as incomplete"
            );
            assert_eq!(o.remediation, None);
            assert!(
                g.pending_operations()
                    .unwrap()
                    .iter()
                    .all(|p| p.id != "dev-k"),
                "not reconciled"
            );
            // The charge stays: hold and spend in place.
            assert_eq!(g.all_policy_reservations().unwrap().len(), 1, "hold kept");
            assert!(
                g.spends_since("demo", 0)
                    .unwrap()
                    .iter()
                    .any(|r| r.ref_id == "dev-k" && r.kind != "release" && r.ts_unix == 90),
                "spend kept"
            );
            // No pause and no reset left.
            let trip = g.latest_breaker_trip("demo").unwrap().unwrap();
            assert!(trip.cleared_unix.is_some(), "trip lifted");
            assert!(
                g.bleed_observations_for_ref_on("demo", PRACTICE_GONE)
                    .unwrap()
                    .is_empty(),
                "its losses left the live ledger"
            );
            assert!(g.has_event_tx("upgrade_011:PracticeRunKept:dev-k").unwrap());
            assert!(
                !g.has_event_tx("upgrade_011:PracticeRunNeedsCheck:dev-k")
                    .unwrap()
            );
        }
        let again = run(&store, &s, 2_000).await;
        assert_eq!(again.practice_kept, 0, "settled: not judged again");
    }

    /// A practice key a newer version has attempted is not closed
    /// as a practice run; it is recorded as conflicting and left as is.
    #[tokio::test]
    async fn a_practice_key_0_1_1_attempted_is_never_closed() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = settings(dir.path(), "http://127.0.0.1:1");
        let url = serve(Stub::default()).await;
        s.rpc_urls.insert("base".into(), url.as_str().into());
        let store = open(&s);
        seed_practice(&store, "dev-k", PRACTICE_GONE);
        store
            .lock()
            .unwrap()
            .record_attempt("dev-k", 1_500, "sim_failed", None, None)
            .unwrap();
        write_audit(
            &s,
            &[practice_broadcast("dev-k", "demo", PRACTICE_GONE, 100)],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!(r.closed_practice, 0);
        let g = store.lock().unwrap();
        assert_eq!(g.get_operation("dev-k").unwrap().unwrap().status, "pending");
        assert!(
            g.has_event_tx("upgrade_011:PracticeRunConflicting:dev-k")
                .unwrap()
        );
    }

    /// A live signature line whose params cannot be read is a
    /// gap: the hold it might name stays.
    #[tokio::test]
    async fn an_unreadable_signature_line_keeps_every_hold() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), "http://127.0.0.1:1");
        let store = open(&s);
        store
            .lock()
            .unwrap()
            .reserve_policy(&hold("h", 300))
            .unwrap();
        let broken = serde_json::json!({"timestamp_unix": 310, "tool": "execute_action",
            "machine": "demo", "mode": "mainnet", "outcome": "signature_requested",
            "params_json": "{broken"})
        .to_string();
        write_audit(&s, &[errored(100), broken, errored(400)]);
        let r = run(&store, &s, 1_000).await;
        assert_eq!(r.released_holds, 0);
        assert!(!r.done);
    }

    /// Any live signature for the key keeps its hold, whatever
    /// the clock said (a clock step back put this one before the hold).
    #[tokio::test]
    async fn any_live_signature_keeps_the_hold_whatever_the_clock() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), "http://127.0.0.1:1");
        let store = open(&s);
        store
            .lock()
            .unwrap()
            .reserve_policy(&hold("h", 300))
            .unwrap();
        write_audit(&s, &[errored(100), signed_line("h", 250), errored(400)]);
        let r = run(&store, &s, 1_000).await;
        assert_eq!(r.released_holds, 0);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .all_policy_reservations()
                .unwrap()
                .len(),
            1
        );
    }

    /// Another operation row naming the practice tx contradicts
    /// it; a close moves only the practice machine's events.
    #[tokio::test]
    async fn a_close_touches_only_its_own_machine_and_never_a_shared_tx() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &rpc_stub(&[CANARY], &[]).await);
        let store = open(&s);
        seed_practice(&store, "dev-shared", PRACTICE_DOWN);
        store
            .lock()
            .unwrap()
            .record_operation(&op(
                "live-other",
                "demo",
                "executed",
                Some(PRACTICE_DOWN),
                "{}",
            ))
            .unwrap();
        seed_practice(&store, "dev-k", PRACTICE_GONE);
        {
            let g = store.lock().unwrap();
            let mut other = chain_event(PRACTICE_GONE, 700);
            other.machine = "demo2".into();
            g.insert_event(&other).unwrap();
            g.set_checkpoint("demo2", 900).unwrap();
        }
        write_audit(
            &s,
            &[
                canary_line(90),
                practice_broadcast("dev-shared", "demo", PRACTICE_DOWN, 100),
                practice_broadcast("dev-k", "demo", PRACTICE_GONE, 101),
            ],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!(r.closed_practice, 1);
        let g = store.lock().unwrap();
        assert_eq!(
            g.get_operation("dev-shared").unwrap().unwrap().status,
            "pending"
        );
        let left = g.events_by_tx(PRACTICE_GONE).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].machine, "demo2");
        assert_eq!(g.checkpoint("demo2").unwrap(), Some(900));
    }

    /// Owner-visible text names no version or "upgrade".
    #[tokio::test]
    async fn a_closed_practice_review_says_so_plainly() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), "http://127.0.0.1:1");
        let store = open(&s);
        store
            .lock()
            .unwrap()
            .insert_pending(&review("pc", "dev"))
            .unwrap();
        write_audit(
            &s,
            &[audit_line(
                "execute_action",
                "demo",
                "dev",
                "confirmation_queued",
                serde_json::json!({"pending_id": "pc"}),
                None,
                None,
                1,
            )],
        );
        assert_eq!(run(&store, &s, 10).await.reviews_closed, 1);
        let g = store.lock().unwrap();
        let e = g.events_between("demo", 0, u64::MAX, 50).unwrap();
        let expired = e.iter().find(|e| e.kind == "ReviewExpired").expect("event");
        assert!(!expired.payload_json.contains("0.1.1"));
        assert!(!expired.payload_json.contains("upgrade"));
    }

    /// Both builds take the budget lock before changing a row;
    /// with it held elsewhere, nothing is released and the pass waits.
    #[tokio::test]
    async fn a_held_budget_lock_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), "http://127.0.0.1:1");
        let store = open(&s);
        store
            .lock()
            .unwrap()
            .reserve_policy(&hold("h", 300))
            .unwrap();
        write_audit(&s, &[errored(100), errored(400)]);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(s.state_dir().join("policy.lock"))
            .unwrap();
        let _held = crate::file_lock::ExclusiveFileLock::try_lock(file)
            .unwrap()
            .unwrap();
        let facts = read_audit(&s.mcp.audit_log);
        let r = run_local(&store, &s, &facts, 1_000, Duration::ZERO).await;
        assert_eq!((r.released_holds, r.deferred), (0, 1));
    }

    /// A row that changes while it is judged unprovable is
    /// not marked; the failed compare-and-set counts as deferred, so the
    /// upgrade does not record done over it.
    #[tokio::test]
    async fn a_failed_manual_check_write_keeps_the_upgrade_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = settings(dir.path(), "http://127.0.0.1:1");
        let store = open(&s);
        let hook_store = store.clone();
        let hook: Hook = Arc::new(move || {
            let g = hook_store.lock().unwrap();
            if let Some(mut o) = g.get_operation("dev-k").unwrap()
                && o.status == "pending"
            {
                o.updated_unix = 999;
                g.record_operation(&o).unwrap();
            }
        });
        let url = serve(Stub {
            on_lookup: Some(hook),
            ..Stub::default()
        })
        .await;
        s.rpc_urls.insert("base".into(), url.as_str().into());
        store
            .lock()
            .unwrap()
            .record_operation(&op("dev-k", "demo", "pending", Some(PRACTICE_GONE), "{}"))
            .unwrap();
        write_audit(
            &s,
            &[practice_broadcast("dev-k", "demo", PRACTICE_GONE, 100)],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!(r.practice_needs_check, 0);
        assert!(r.deferred >= 1);
        assert!(!r.done);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_operation("dev-k")
                .unwrap()
                .unwrap()
                .status,
            "pending"
        );
    }

    /// A practice line whose records conflict is not
    /// silently dropped before done: it is recorded as conflicting (the row
    /// itself is left exactly as it is).
    #[tokio::test]
    async fn a_conflicting_practice_line_is_recorded_before_done() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), "http://127.0.0.1:1");
        let store = open(&s);
        store
            .lock()
            .unwrap()
            .record_operation(&op("k", "demo", "executed", Some(PRACTICE_DOWN), "{}"))
            .unwrap();
        write_audit(&s, &[practice_broadcast("k", "demo", PRACTICE_GONE, 100)]);
        let r = run(&store, &s, 1_000).await;
        assert!(r.done);
        let g = store.lock().unwrap();
        assert!(
            g.has_event_tx("upgrade_011:PracticeRunConflicting:k")
                .unwrap()
        );
        assert_eq!(g.get_operation("k").unwrap().unwrap().status, "executed");
    }

    /// When the boot read fails, nothing is known to be
    /// post-boot: every line read later can still be a gap.
    #[test]
    fn a_failed_boot_read_never_makes_old_lines_post_boot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        std::fs::create_dir_all(&path).unwrap(); // unreadable at boot
        let mut reader = AuditReader::new(&path);
        reader.refresh();
        reader.seal();
        assert!(reader.facts().unreadable);
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, "{broken\n".to_string() + &signed_line("k", 1) + "\n").unwrap();
        reader.refresh();
        assert_eq!(reader.facts().gaps, 1, "an old malformed line is a gap");
        assert!(!reader.facts().complete());
    }

    /// A log that shrinks or disappears after boot was
    /// rewritten: what it said before is kept, and nothing is proved from
    /// it any more (a lost signature must not free a hold).
    #[test]
    fn a_log_rewritten_after_boot_proves_nothing_and_forgets_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        std::fs::write(
            &path,
            signed_line("k1", 1) + "\n" + &signed_line("k2", 2) + "\n",
        )
        .unwrap();
        let mut reader = AuditReader::new(&path);
        reader.refresh();
        reader.seal();
        std::fs::write(&path, signed_line("k3", 3) + "\n").unwrap();
        reader.refresh();
        assert!(reader.facts().signed.contains_key("k1"), "kept");
        assert!(!reader.facts().complete());
        std::fs::remove_file(&path).unwrap();
        reader.refresh();
        assert!(reader.facts().signed.contains_key("k1"), "kept");
        assert!(!reader.facts().complete());
    }

    /// With no audit log at boot there is no boundary. A log that appears
    /// later is entirely legacy record, so a malformed line in it is a gap.
    /// Real boot path (boot, then the background refresh).
    #[tokio::test]
    async fn a_log_that_appears_after_boot_is_all_pre_boot() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), "http://127.0.0.1:1");
        let store = open(&s);
        let reader = boot(&store, &s, 1_000).await;
        assert!(reader.facts().missing);
        std::fs::write(
            &s.mcp.audit_log,
            "{broken\n".to_string() + &signed_line("k", 1) + "\n",
        )
        .unwrap();
        let reader = refreshed(reader).await;
        assert_eq!(reader.facts().gaps, 1);
        assert!(!reader.facts().complete());
    }

    fn undated_practice(key: &str, tx: &str) -> String {
        serde_json::json!({"tool": "execute_action", "machine": "demo", "mode": "dev",
            "outcome": "broadcast", "tx_hash": tx,
            "params_json": serde_json::json!({"idempotency_key": key}).to_string()})
        .to_string()
    }

    /// A legacy practice line that is undated, or dated after the
    /// upgrade started (a clock ahead), is not skipped: it is recorded as
    /// conflicting before done, and its row is left as it is.
    #[tokio::test]
    async fn an_undated_or_future_dated_practice_line_is_recorded_as_conflicting() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &rpc_stub(&[CANARY], &[]).await);
        let store = open(&s);
        seed_practice(&store, "undated", PRACTICE_GONE);
        seed_practice(&store, "future", PRACTICE_DOWN);
        write_audit(
            &s,
            &[
                canary_line(90),
                undated_practice("undated", PRACTICE_GONE),
                practice_broadcast("future", "demo", PRACTICE_DOWN, 5_000),
            ],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!(r.closed_practice, 0);
        assert!(r.done);
        let g = store.lock().unwrap();
        for key in ["undated", "future"] {
            assert!(
                g.has_event_tx(&format!("upgrade_011:PracticeRunConflicting:{key}"))
                    .unwrap()
            );
            assert_eq!(g.get_operation(key).unwrap().unwrap().status, "pending");
        }
    }

    /// The legacy era is the log's bytes before the boot boundary, not the
    /// clock. A practice line written after boot is newer, even dated before
    /// the upgrade started (a clock step back).
    #[tokio::test]
    async fn a_practice_line_written_after_boot_is_never_a_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &rpc_stub(&[CANARY], &[]).await);
        let store = open(&s);
        seed_practice(&store, "late", PRACTICE_GONE);
        write_audit(&s, &[canary_line(90)]);
        let reader = boot(&store, &s, 1_000).await;
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&s.mcp.audit_log)
            .unwrap();
        f.write_all((practice_broadcast("late", "demo", PRACTICE_GONE, 100) + "\n").as_bytes())
            .unwrap();
        let reader = refreshed(reader).await;
        let r = run_practice(
            &store,
            &s,
            reader.facts(),
            1_100,
            Duration::ZERO,
            PROOF_PASS_BUDGET,
        )
        .await;
        assert_eq!(r.closed_practice, 0);
        let g = store.lock().unwrap();
        assert_eq!(g.get_operation("late").unwrap().unwrap().status, "pending");
        assert!(
            !g.has_event_tx("upgrade_011:PracticeRunClosed:late")
                .unwrap()
        );
    }

    /// A practice row is closed only if its ledger row predates
    /// the upgrade and records no send probe; otherwise it is conflicting.
    #[tokio::test]
    async fn only_an_old_unprobed_row_can_be_closed_as_practice() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &rpc_stub(&[CANARY], &[]).await);
        let store = open(&s);
        {
            let g = store.lock().unwrap();
            // Written after the upgrade started (record_operation keeps the
            // first created_unix, so the row is created that way).
            let mut new_row = op("new-row", "demo", "pending", Some(PRACTICE_GONE), "{}");
            new_row.created_unix = 1_500;
            new_row.updated_unix = 1_500;
            g.record_operation(&new_row).unwrap();
            g.insert_event(&chain_event(PRACTICE_GONE, 500)).unwrap();
            g.record_operation(&op(
                "probed",
                "demo",
                "pending",
                Some(PRACTICE_DOWN),
                r#"{"broadcast_probe":{"from":"0x5aFE00000000000000000000000000000000A001","chain":"base","nonce":7}}"#,
            ))
            .unwrap();
            g.insert_event(&chain_event(PRACTICE_DOWN, 501)).unwrap();
        }
        write_audit(
            &s,
            &[
                canary_line(90),
                practice_broadcast("new-row", "demo", PRACTICE_GONE, 100),
                practice_broadcast("probed", "demo", PRACTICE_DOWN, 101),
            ],
        );
        let r = run(&store, &s, 1_000).await;
        assert_eq!(r.closed_practice, 0);
        let g = store.lock().unwrap();
        for key in ["new-row", "probed"] {
            assert!(
                g.has_event_tx(&format!("upgrade_011:PracticeRunConflicting:{key}"))
                    .unwrap()
            );
            assert_eq!(g.get_operation(key).unwrap().unwrap().status, "pending");
        }
    }

    /// A log replaced by another file of the same size or
    /// larger is a rewrite (its identity changed), not an append.
    #[test]
    fn a_replaced_log_is_a_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        std::fs::write(&path, signed_line("k1", 1) + "\n").unwrap();
        let mut reader = AuditReader::new(&path);
        reader.refresh();
        reader.seal();
        let other = dir.path().join("other.jsonl");
        std::fs::write(
            &other,
            signed_line("k2", 2) + "\n" + &signed_line("k3", 3) + "\n",
        )
        .unwrap();
        std::fs::rename(&other, &path).unwrap();
        reader.refresh();
        assert!(reader.facts().rewritten);
        assert!(!reader.facts().complete());
        assert!(reader.facts().signed.contains_key("k1"), "kept");
    }

    /// A background read that panics marks the log rewritten
    /// for the rest of this boot: nothing is proved from it again.
    #[tokio::test]
    async fn a_panicking_log_read_marks_the_log_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        std::fs::write(&path, signed_line("k1", 1) + "\n").unwrap();
        let reader = refreshed_with(AuditReader::new(&path), |_| panic!("read failed")).await;
        assert!(reader.facts().rewritten);
        let reader = refreshed(reader).await;
        assert!(!reader.facts().complete(), "never proves anything again");
    }

    /// Owner-facing wording is plain: no "operator", no jargon.
    #[test]
    fn owner_facing_wording_is_plain() {
        for text in [UNRESOLVED, PRACTICE_CLOSED] {
            let lower = text.to_ascii_lowercase();
            for jargon in ["operator", "double-execute", "endpoint", "rpc", "nonce"] {
                assert!(!lower.contains(jargon), "{jargon:?} in {text:?}");
            }
        }
    }

    #[test]
    fn a_hook_refusal_after_signing_is_not_an_unresolved_send() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        let lines = [
            audit_line(
                "execute_action",
                "demo",
                "mainnet",
                "signature_requested",
                serde_json::json!({"idempotency_key":"k"}),
                None,
                None,
                1,
            ),
            audit_line(
                "execute_action",
                "demo",
                "mainnet",
                "refused",
                serde_json::json!({}),
                None,
                Some("refused. NOTHING WAS SENT."),
                2,
            ),
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        let facts = read_audit(&path);
        assert!(facts.refused_after_signing.contains("k"));
        assert!(!facts.unresolved_signing("k"));
    }
}
