//! Browsers paired with this Orbit through the remote portal (relay protocol §4.1a).
//!
//! The store is `<state dir>/portal-pairings.json`:
//! `{"pairings":[{"id","owner","created_unix","expires_unix","last_used_unix"}]}`.
//! This module only lists and ends pairings; the relay client creates and touches them.
//! A missing file is an empty list; an unreadable or damaged one is an error, so ending a
//! pairing never rewrites rows it could not read. Writes go to a temp file, then rename.
//! The store never holds the pairing secret in a field this module returns.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const FILE: &str = "portal-pairings.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pairing {
    pub id: String,
    /// The Safe owner who paired the browser, checksummed.
    pub owner: String,
    pub created_unix: i64,
    pub expires_unix: i64,
    pub last_used_unix: Option<i64>,
}

/// The whole file. Fields this module does not know (the relay client's own) are kept
/// as they are when a pairing is ended.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    pairings: Vec<serde_json::Value>,
    #[serde(flatten)]
    rest: serde_json::Map<String, serde_json::Value>,
}

fn path(state_dir: &Path) -> PathBuf {
    state_dir.join(FILE)
}

/// Serialises every read-change-write in this process.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn invalid(e: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string())
}

fn read(state_dir: &Path) -> std::io::Result<Store> {
    match std::fs::read(path(state_dir)) {
        Ok(b) => serde_json::from_slice(&b).map_err(invalid),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(e) => Err(e),
    }
}

fn write(state_dir: &Path, store: &Store) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    let target = path(state_dir);
    let tmp = target.with_extension(format!("json.{}.tmp", std::process::id()));
    let bytes = serde_json::to_vec_pretty(store).map_err(invalid)?;
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(tmp, target)
}

/// Every pairing, newest first. A row that does not parse is an error, never skipped.
pub fn list(state_dir: &Path) -> std::io::Result<Vec<Pairing>> {
    let store = read(state_dir)?;
    let mut out = store
        .pairings
        .into_iter()
        .map(|v| serde_json::from_value::<Pairing>(v).map_err(invalid))
        .collect::<std::io::Result<Vec<_>>>()?;
    out.sort_by_key(|p| std::cmp::Reverse(p.created_unix));
    Ok(out)
}

/// End one pairing. `Ok(false)` when no pairing has this id.
pub fn end(state_dir: &Path, id: &str) -> std::io::Result<bool> {
    let _guard = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut store = read(state_dir)?;
    let before = store.pairings.len();
    store
        .pairings
        .retain(|v| v.get("id").and_then(|i| i.as_str()) != Some(id));
    if store.pairings.len() == before {
        return Ok(false);
    }
    write(state_dir, &store)?;
    Ok(true)
}

#[cfg(test)]
#[path = "portal_pairings_tests.rs"]
mod tests;
