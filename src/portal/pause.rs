//! A paired browser's pause (relay-protocol-v1 §4.4, §4.5).
//!
//! A sealed p2o message carries exactly one thing a relay message can ask:
//! pause, soft only or on-chain too. It is parsed into [`RelayInput`], an enum
//! with one variant; nothing here reaches the owner page's HTTP router, and a
//! test over every route in its table keeps it that way. Resume is never
//! reachable: only the owner lifts a pause, on their own page or in their
//! Safe app.
//!
//! Each pause is applied once (its `pause_id` is kept until the pairing ends),
//! never when it was made before the owner's last resume, and only while the
//! pairing's owner still controls at least one configured Safe, read again at
//! pause time (Security, P5). Its receipt goes into the next snapshot.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::snapshot::PauseReceipt;

/// The page's numbered pause slots (`PAUSE_SLOTS` in portal-core.js).
pub const PAUSE_SLOTS: u32 = 4;
/// The largest sealed pause the page sends (`PAUSE_MAX`).
pub const PAUSE_MAX: usize = 4096;
/// How often a running Orbit looks for pauses (§4.4: every 60 s while awake).
pub const CHECK_EVERY_S: u64 = 60;
/// Receipts carried in each snapshot (the page needs only its latest).
pub const RECEIPTS_KEPT: usize = PAUSE_SLOTS as usize;
/// The indexer flag set when the owner resumes the agent: a pause made
/// before it is not applied.
pub const RESUMED_AT_FLAG: &str = "execution_resumed_at";

/// Everything a relay message can ask of Orbit (§4.5). One variant, on purpose:
/// adding one is a protocol change and needs its own review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayInput {
    Pause { onchain: bool },
}

/// The page's pause body, exactly (portal-core.js `pauseBody`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    v: u8,
    kind: String,
    pause_id: String,
    onchain: bool,
    created_at: u64,
}

/// One pause, read and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pause {
    pub pause_id: String,
    pub created_at: u64,
    pub input: RelayInput,
}

/// Why a message was not taken (codes only, for the log).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    TooBig,
    Unreadable,
    Malformed,
    UnknownKind,
}

impl Refused {
    pub fn code(self) -> &'static str {
        match self {
            Refused::TooBig => "too_big",
            Refused::Unreadable => "unreadable",
            Refused::Malformed => "malformed",
            Refused::UnknownKind => "unknown_kind",
        }
    }
}

fn is_hex32(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The opened plaintext as a pause, or why not. Any kind but `pause`, any
/// other field, or a malformed id is refused.
pub fn parse(plain: &[u8]) -> Result<Pause, Refused> {
    let b: Body = serde_json::from_slice(plain).map_err(|_| Refused::Malformed)?;
    if b.v != 1 || !is_hex32(&b.pause_id) || b.created_at == 0 {
        return Err(Refused::Malformed);
    }
    let input = match b.kind.as_str() {
        "pause" => RelayInput::Pause { onchain: b.onchain },
        _ => return Err(Refused::UnknownKind),
    };
    Ok(Pause {
        pause_id: b.pause_id,
        created_at: b.created_at,
        input,
    })
}

/// Open one sealed p2o slot of an inbox and parse it.
pub fn open(
    keys: &super::keys::PairingKeys,
    m: &[u8; 16],
    seq: u32,
    sealed: &[u8],
) -> Result<Pause, Refused> {
    if sealed.len() > PAUSE_MAX {
        return Err(Refused::TooBig);
    }
    let plain = keys
        .open_p2o(&super::snapshot::inbox_aad(m, "p2o", seq), sealed)
        .ok_or(Refused::Unreadable)?;
    parse(&plain)
}

/// What to do with a pause that parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Apply(RelayInput),
    /// Already applied under this pairing.
    Seen,
    /// Made before the owner's last resume.
    OlderThanResume,
}

pub fn decide(p: &Pause, seen: &Seen, resumed_at: Option<u64>) -> Decision {
    if seen.ids.contains_key(&p.pause_id) {
        return Decision::Seen;
    }
    if resumed_at.is_some_and(|r| p.created_at < r) {
        return Decision::OlderThanResume;
    }
    Decision::Apply(p.input)
}

/// One pairing's pauses: the ids taken (with when) and the receipts still shown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub ids: BTreeMap<String, u64>,
    pub receipts: Vec<PauseReceipt>,
}

impl Seen {
    pub fn take(&mut self, pause_id: &str, at: u64, receipt: Option<PauseReceipt>) {
        self.ids.insert(pause_id.to_string(), at);
        if let Some(r) = receipt {
            self.receipts.push(r);
            let extra = self.receipts.len().saturating_sub(RECEIPTS_KEPT);
            self.receipts.drain(..extra);
        }
    }
}

static LOCK: Mutex<()> = Mutex::new(());

fn path(state_dir: &Path) -> PathBuf {
    state_dir.join("portal-pauses.json")
}

fn load_all(state_dir: &Path) -> std::io::Result<BTreeMap<String, Seen>> {
    match std::fs::read(path(state_dir)) {
        Ok(b) => serde_json::from_slice(&b)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e),
    }
}

/// One pairing's record (empty when none).
pub fn load(state_dir: &Path, pairing_id: &str) -> std::io::Result<Seen> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    Ok(load_all(state_dir)?.remove(pairing_id).unwrap_or_default())
}

/// Save one pairing's record and drop those of pairings no longer live.
pub fn save(
    state_dir: &Path,
    pairing_id: &str,
    seen: &Seen,
    live: &[String],
) -> std::io::Result<()> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load_all(state_dir)?;
    all.insert(pairing_id.to_string(), seen.clone());
    all.retain(|k, _| live.iter().any(|l| l == k));
    let text = serde_json::to_vec(&all)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    crate::portal::pairing::write_private(&path(state_dir), &text)
}

/// The receipts a pairing's snapshot carries.
pub fn receipts(state_dir: &Path, pairing_id: &str) -> Vec<PauseReceipt> {
    load(state_dir, pairing_id)
        .map(|s| s.receipts)
        .unwrap_or_default()
}

/// The receipt's `done` for an on-chain pause: every network paused or sent by
/// the guardian → `onchain`; any waiting for the owner's Safe app →
/// `waiting_owner`; otherwise (unreadable or not done) the soft pause stands.
pub fn onchain_done(states: &[crate::owner::onchain_pause::OnchainState]) -> &'static str {
    use crate::owner::onchain_pause::OnchainState as S;
    if states.contains(&S::WaitingForYou) {
        "waiting_owner"
    } else if !states.is_empty() && states.iter().all(|s| matches!(s, S::Paused | S::Sent)) {
        "onchain"
    } else {
        "soft"
    }
}

#[cfg(test)]
#[path = "pause_tests.rs"]
mod tests;
