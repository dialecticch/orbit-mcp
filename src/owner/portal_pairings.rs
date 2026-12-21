//! Browsers paired with this Orbit through the remote portal (relay protocol §4.1a).
//!
//! The store is `<state dir>/portal-pairings.json`:
//! `{"pairings":[{"id","owner","created_unix","expires_unix","last_used_unix"}]}`.
//! The owner page lists and ends pairings; the relay client creates, checks and touches
//! them through [`create`], [`live`] and [`touch`]. Every read-change-write holds
//! [`locked`] (this process's mutex, then an advisory `flock` on `portal-pairings.lock`
//! for other Orbit processes), so a touch can never write back a pairing that an end
//! removed after the touch read the file.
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

/// Serialises every read-change-write in this process; [`locked`] adds the file lock.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

const LOCK_FILE: &str = "portal-pairings.lock";

/// Run one read-change-write of the store under the in-process mutex and an
/// advisory `flock` on `<state dir>/portal-pairings.lock`. Waits up to 5 s.
fn locked<T>(state_dir: &Path, f: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    let _in_process = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    std::fs::create_dir_all(state_dir)?;
    let lock_path = state_dir.join(LOCK_FILE);
    let started = std::time::Instant::now();
    let _across_processes = loop {
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).truncate(false).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        match crate::file_lock::ExclusiveFileLock::try_lock(opts.open(&lock_path)?)? {
            Some(lock) => break lock,
            None if started.elapsed() < std::time::Duration::from_secs(5) => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            None => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "the paired browsers are being saved by another Orbit process",
                ));
            }
        }
    };
    f()
}

fn row_id(v: &serde_json::Value) -> Option<&str> {
    v.get("id").and_then(|i| i.as_str())
}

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
    locked(state_dir, || {
        let mut store = read(state_dir)?;
        let before = store.pairings.len();
        store.pairings.retain(|v| row_id(v) != Some(id));
        if store.pairings.len() == before {
            return Ok(false);
        }
        write(state_dir, &store)?;
        Ok(true)
    })
}

/// Add a new pairing row (the relay client's, with its own fields such as the secret).
/// The row must parse as a [`Pairing`]; an id already in the store is refused.
pub fn create(state_dir: &Path, row: serde_json::Value) -> std::io::Result<()> {
    let id = serde_json::from_value::<Pairing>(row.clone())
        .map_err(invalid)?
        .id;
    locked(state_dir, || {
        let mut store = read(state_dir)?;
        if store
            .pairings
            .iter()
            .any(|v| row_id(v) == Some(id.as_str()))
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "a pairing with this id exists",
            ));
        }
        store.pairings.push(row);
        write(state_dir, &store)
    })
}

/// The stored row for `id` if it exists and has not expired at `now_unix`; check this on
/// every relay request. `None` means refuse (and close any live session for it).
pub fn live(
    state_dir: &Path,
    id: &str,
    now_unix: i64,
) -> std::io::Result<Option<serde_json::Value>> {
    let store = read(state_dir)?;
    for v in store.pairings {
        if row_id(&v) == Some(id) {
            let p = serde_json::from_value::<Pairing>(v.clone()).map_err(invalid)?;
            return Ok((now_unix < p.expires_unix).then_some(v));
        }
    }
    Ok(None)
}

/// The stored row for `id`, expired or not (to close its inbox when it ends).
pub fn raw(state_dir: &Path, id: &str) -> std::io::Result<Option<serde_json::Value>> {
    Ok(read(state_dir)?
        .pairings
        .into_iter()
        .find(|v| row_id(v) == Some(id)))
}

/// Record a use of a live pairing. Never adds a row: `Ok(false)` when the id is gone
/// (ended) or expired, and the store is left as it is.
pub fn touch(state_dir: &Path, id: &str, now_unix: i64) -> std::io::Result<bool> {
    locked(state_dir, || {
        let mut store = read(state_dir)?;
        let Some(v) = store.pairings.iter_mut().find(|v| row_id(v) == Some(id)) else {
            return Ok(false);
        };
        let p = serde_json::from_value::<Pairing>(v.clone()).map_err(invalid)?;
        if now_unix >= p.expires_unix {
            return Ok(false);
        }
        if let Some(obj) = v.as_object_mut() {
            obj.insert("last_used_unix".into(), now_unix.into());
        }
        write(state_dir, &store)?;
        Ok(true)
    })
}

#[cfg(test)]
#[path = "portal_pairings_tests.rs"]
mod tests;
