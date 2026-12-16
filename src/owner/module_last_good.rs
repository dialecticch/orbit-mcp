//! The last good on-chain read of each wallet's module settings.
//!
//! A read that fails keeps the last good values on the page, marked `stale` with when they were
//! read, instead of an empty panel. The values are kept on disk, so they survive a restart. A
//! change is always prepared from a new read, never from these values.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use alloy::primitives::Address;
use serde_json::Value;

use super::module_settings::Snapshot;
use super::protection_status::read_field;

/// What the page shows when the read failed; the panel already says this sentence.
pub const UNREAD: &str = "The current on-chain values couldn’t be read.";

/// How old a saved read may be and still stand in for a failed one.
pub const MAX_AGE_SECS: i64 = 24 * 60 * 60;

#[derive(serde::Deserialize, serde::Serialize)]
struct Saved {
    observed_at: i64,
    snapshot: Snapshot,
}

fn path(state_dir: &Path) -> PathBuf {
    state_dir.join("owner").join("module-last.json")
}

fn load(state_dir: &Path) -> BTreeMap<String, Value> {
    std::fs::read(path(state_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Keeps a good read, whole-file replace in the same folder.
pub fn save(state_dir: &Path, snapshot: &Snapshot, now: i64) -> std::io::Result<()> {
    let mut all = load(state_dir);
    let entry = Saved {
        observed_at: now,
        snapshot: snapshot.clone(),
    };
    all.insert(snapshot.machine.clone(), serde_json::to_value(entry)?);
    let path = path(state_dir);
    let dir = path.parent().unwrap_or(state_dir);
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut tmp, &serde_json::to_vec(&all)?)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path).map_err(|e| e.error)?;
    std::fs::File::open(dir)?.sync_all()?;
    Ok(())
}

/// The last good read of this same wallet on this same network, with when it was read, if it is
/// at most a day old. Anything unreadable is no saved read.
pub fn load_for(
    state_dir: &Path,
    machine: &str,
    chain: &str,
    safe: Address,
    now: i64,
) -> Option<(Snapshot, i64)> {
    let saved: Saved = serde_json::from_value(load(state_dir).remove(machine)?).ok()?;
    let age = now.checked_sub(saved.observed_at)?;
    let s = saved.snapshot;
    // The name may now point at another wallet or network.
    (s.machine == machine
        && s.chain == chain
        && s.safe == safe
        && (0..=MAX_AGE_SECS).contains(&age))
    .then_some((s, saved.observed_at))
}

/// The route's `read` field.
pub fn read(fresh: bool, observed_at: Option<i64>) -> Value {
    if fresh {
        read_field("fresh", observed_at, None)
    } else if observed_at.is_some() {
        read_field("stale", observed_at, Some(UNREAD))
    } else {
        read_field("unread", None, Some(UNREAD))
    }
}

#[cfg(test)]
#[path = "module_last_good_tests.rs"]
mod tests;
