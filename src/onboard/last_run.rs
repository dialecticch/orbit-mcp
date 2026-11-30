//! The last quick-setup run's own words, on disk, so a wizard or Console tab that never made the
//! call can show why the run stopped.
//!
//! Best-effort, like the run marker: a setup must not fail because a log could not be written. An
//! unreadable file is `None`, never a rail refusal.

use super::quick_setup::Store;
use serde::{Deserialize, Serialize};

/// Where a chain's last run log lives. `_` prefix: not a receipt label.
pub const FILE_NAME: &str = "_last_run.json";

/// GET path served by the owner page; a sibling log, not the rail contract.
pub const PATH: &str = "/api/onboarding/last-run";

/// Sidecar file for the typed outcome of the last broadcast attempt.
pub const BROADCAST_FILE_NAME: &str = "_last_broadcast.json";

/// What the last send of a step did, as the executor observed it. Typed so a
/// reader never has to infer "still in flight" from the stop sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BroadcastRecord {
    /// `QuickSetupState::label` of the step that was sent.
    pub step: String,
    /// `confirmed` | `unconfirmed` | `reverted` | `send_failed`.
    pub state: String,
    pub tx_hash: Option<String>,
    pub detail: String,
    pub at_unix: u64,
    /// The operator nonce the send was made at, when it could be read before sending, so a dropped
    /// transaction can be proven.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<u64>,
}

/// What became of an unconfirmed send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendFate {
    /// Known to the node, or something is still pending: it may still land.
    MayLand,
    /// Past the executor's own confirmation window, unknown to the node, its
    /// Past the executor's own confirmation window, unknown to the node, its nonce unused and
    /// nothing pending. One node's view: the run checks the chain first before trying again.
    Gone,
    /// Another transaction, with a DIFFERENT hash, is known to have used its
    /// nonce: it can never land.
    ///
    /// Not produced today: `operator_send_fate` always passes `nonce_holder: None`, so a used nonce
    /// is `Gone`.
    Replaced,
}

/// The fate of an unconfirmed send, from one endpoint's facts. `None` when it is too early or a
/// fact is missing, so nothing is claimed.
///
/// `nonce_holder` is the hash of the transaction known to have mined at the send's nonce. Only a
/// different known hash is `Replaced`; a used nonce with an unknown holder is `Gone`, which is safe
/// to retry because the run checks the chain first.
pub fn send_fate(
    rec: &BroadcastRecord,
    now_unix: u64,
    window_s: u64,
    tx_known: Option<bool>,
    latest_nonce: Option<u64>,
    pending_nonce: Option<u64>,
    nonce_holder: Option<&str>,
) -> Option<SendFate> {
    if rec.state != "unconfirmed" {
        return None;
    }
    let original = rec.tx_hash.as_deref()?;
    let nonce = rec.nonce?;
    if tx_known? {
        return Some(SendFate::MayLand);
    }
    let latest = latest_nonce?;
    if latest > nonce {
        return Some(match nonce_holder {
            Some(holder) if !holder.eq_ignore_ascii_case(original) => SendFate::Replaced,
            _ => SendFate::Gone,
        });
    }
    if pending_nonce? > latest {
        return Some(SendFate::MayLand);
    }
    (now_unix >= rec.at_unix.saturating_add(window_s)).then_some(SendFate::Gone)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastRun {
    pub chain: String,
    /// `QuickSetupState::label` of how far the machine got.
    pub reached: String,
    pub complete: bool,
    pub stopped: Option<String>,
    pub stopped_state: Option<String>,
    /// The run's own lines, verbatim.
    pub lines: Vec<String>,
    pub at_unix: u64,
    /// The last broadcast outcome for the step the run stopped on, if a send happened there. Absent
    /// when none was recorded.
    #[serde(default)]
    pub broadcast: Option<BroadcastRecord>,
    /// The typed stop code (`runner::stop_code`) of the run this log records, so a reloaded page
    /// shows the same stop. Absent on runs that stopped for a wait or a person's step.
    #[serde(default)]
    pub stopped_code: Option<String>,
    /// Whether trying again can help, kept with `stopped_code` when Orbit's refusal said so, so a
    /// reloaded page offers the same Try again. Absent when unknown.
    #[serde(default)]
    pub retry: Option<bool>,
}

impl LastRun {
    pub fn now(
        chain: impl Into<String>,
        reached: impl Into<String>,
        complete: bool,
        stopped: Option<String>,
        stopped_state: Option<String>,
        lines: Vec<String>,
    ) -> Self {
        Self {
            chain: chain.into(),
            reached: reached.into(),
            complete,
            stopped,
            stopped_state,
            lines,
            at_unix: now_unix(),
            broadcast: None,
            stopped_code: None,
            retry: None,
        }
    }
}

/// Write, or with `None` remove, the typed broadcast sidecar. Best-effort,
/// like the log itself.
pub fn record_broadcast(store: &Store, chain: &str, rec: Option<&BroadcastRecord>) {
    let path = store.last_broadcast_path(chain);
    match rec {
        Some(rec) => {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(body) = serde_json::to_string_pretty(rec) {
                let _ = std::fs::write(path, body);
            }
        }
        None => {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub fn read_broadcast(store: &Store, chain: &str) -> Option<BroadcastRecord> {
    let raw = std::fs::read_to_string(store.last_broadcast_path(chain)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Write the log. Failures are swallowed on purpose (best-effort, see the module doc).
pub fn record(store: &Store, rec: &LastRun) {
    let path = store.last_run_path(&rec.chain);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(body) = serde_json::to_string_pretty(rec) {
        let _ = std::fs::write(path, body);
    }
}

/// `None` when nothing has been recorded, or the file cannot be read.
pub fn read(store: &Store, chain: &str) -> Option<LastRun> {
    let path = store.last_run_path(chain);
    let raw = std::fs::read_to_string(path).ok()?;
    let rec: LastRun = serde_json::from_str(&raw).ok()?;
    if rec.chain != chain {
        return None;
    }
    Some(rec)
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onboard::quick_setup::{QuickSetupState, Store};

    #[test]
    fn a_written_stop_reads_back_and_a_missing_file_is_none() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::new(d.path());
        assert!(read(&s, "base").is_none(), "nothing written yet");

        let rec = LastRun::now(
            "base",
            "safe_deployed",
            false,
            Some("module_deployed is not done: no receipt".into()),
            Some("module_deployed".into()),
            vec!["safe deployed".into(), "module did not complete".into()],
        );
        record(&s, &rec);
        let got = read(&s, "base").expect("the log we just wrote");
        assert_eq!(got.chain, "base");
        assert_eq!(got.reached, "safe_deployed");
        assert_eq!(got.stopped_state.as_deref(), Some("module_deployed"));
        assert_eq!(
            got.stopped.as_deref(),
            Some("module_deployed is not done: no receipt")
        );
        assert!(
            got.lines
                .last()
                .unwrap()
                .contains("module did not complete")
        );
        assert!(!got.complete);
        assert!(
            read(&s, "mainnet").is_none(),
            "another chain must not inherit this log"
        );
    }

    #[test]
    fn the_log_cannot_collide_with_a_receipt_or_the_run_marker() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::new(d.path());
        let log = s.last_run_path("base");
        assert_ne!(log, s.running_path("base"));
        for state in QuickSetupState::ORDER {
            assert_ne!(
                s.path_for("base", state),
                log,
                "last-run log shares a path with the `{}` receipt",
                state.label()
            );
        }
        assert!(log.ends_with(FILE_NAME));
    }
}

#[cfg(test)]
mod broadcast_record_tests {
    use super::*;

    #[test]
    fn the_typed_record_rides_with_the_log_and_older_logs_still_read() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("quick-setup"));
        assert!(read_broadcast(&store, "base").is_none());
        let rec = BroadcastRecord {
            step: "ownership_transferred".into(),
            state: "unconfirmed".into(),
            tx_hash: Some("0xabc".into()),
            detail: "no receipt within 120s".into(),
            at_unix: 7,
            nonce: None,
        };
        record_broadcast(&store, "base", Some(&rec));
        assert_eq!(read_broadcast(&store, "base").as_ref(), Some(&rec));
        let mut log = LastRun::now(
            "base",
            "proposer_set",
            false,
            Some("stopped".into()),
            Some("ownership_transferred".into()),
            vec![],
        );
        log.broadcast = read_broadcast(&store, "base");
        record(&store, &log);
        assert_eq!(read(&store, "base").unwrap().broadcast, Some(rec));
        record_broadcast(&store, "base", None);
        assert!(read_broadcast(&store, "base").is_none());
        let older = serde_json::json!({"chain":"base","reached":"safe_deployed","complete":false,"stopped":null,"stopped_state":null,"lines":[],"at_unix":1});
        let parsed: LastRun = serde_json::from_value(older).unwrap();
        assert!(parsed.broadcast.is_none());
    }
}

#[cfg(test)]
mod dropped_tests {
    use super::*;

    /// A send is proven dropped only past the executor's own confirmation window, unknown to the
    /// node, at an unused nonce, with nothing pending. A missing fact or an early read claims
    /// nothing.
    #[test]
    fn a_dropped_send_is_proven_or_nothing_is_claimed() {
        use SendFate::*;
        let original = format!("0x{}", "ab".repeat(32));
        let rec = BroadcastRecord {
            step: "safe_deployed".into(),
            state: "unconfirmed".into(),
            tx_hash: Some(original.clone()),
            detail: "no receipt".into(),
            at_unix: 1_000,
            nonce: Some(7),
        };
        let w = 120;
        let fate = |now, known, latest, pending, holder| {
            send_fate(&rec, now, w, known, latest, pending, holder)
        };
        assert_eq!(fate(1_200, Some(false), Some(7), Some(7), None), Some(Gone));
        assert_eq!(
            fate(1_100, Some(false), Some(7), Some(7), None),
            None,
            "too early"
        );
        assert_eq!(
            fate(1_200, Some(true), Some(7), Some(7), None),
            Some(MayLand),
            "known"
        );
        // Another, different, known transaction used the nonce.
        let other = format!("0x{}", "cd".repeat(32));
        assert_eq!(
            fate(1_010, Some(false), Some(8), Some(8), Some(&other)),
            Some(Replaced)
        );
        // The original mined on a node that does not index it: the nonce is
        // used, its holder unknown. Never "Replaced".
        assert_eq!(fate(1_010, Some(false), Some(8), Some(8), None), Some(Gone));
        let same_upper = original.to_uppercase().replace("0X", "0x");
        assert_eq!(
            fate(1_010, Some(false), Some(8), Some(8), Some(&same_upper)),
            Some(Gone)
        );
        assert_eq!(
            fate(1_200, Some(false), Some(7), Some(8), None),
            Some(MayLand),
            "pending"
        );
        assert_eq!(fate(1_200, None, Some(7), Some(7), None), None, "unread");
        let no_nonce = BroadcastRecord {
            nonce: None,
            ..rec.clone()
        };
        assert_eq!(
            send_fate(&no_nonce, 1_200, w, Some(false), Some(7), Some(7), None),
            None
        );
        let failed = BroadcastRecord {
            state: "send_failed".into(),
            ..rec.clone()
        };
        assert_eq!(
            send_fate(&failed, 1_200, w, Some(false), Some(7), Some(7), None),
            None
        );
    }
}
