//! The shared shape of a small per-key JSON file store: one JSON file under a
//! directory, named by a sanitized key; a sibling `.lock` file whose
//! exclusive hold serializes every read-modify-write across threads and
//! processes (never the JSON inode itself — atomic replacement changes it);
//! atomic, private (0600-in-0700) writes.
//!
//! Used by the installed-package registry (`registry`, keyed by machine) and
//! the pending-collect record (`pending_collect::store`, keyed by machine) —
//! kept as one implementation so the two stores cannot drift apart.

use std::path::{Path, PathBuf};

use crate::{Error, Result};

/// Sanitize an arbitrary key (a machine name, a config section) into a
/// filesystem-tame stem: ASCII alphanumerics, `-` and `_` pass through,
/// everything else becomes `_`.
pub(crate) fn safe_stem(key: &str) -> String {
    key.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// `<dir>/<safe_stem(key)>.json`.
pub(crate) fn json_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{}.json", safe_stem(key)))
}

/// Serialize the complete read/modify/replace for the record at
/// `json_path(dir, key)`, across independent handles and processes.
pub(crate) fn mutation_lock(dir: &Path, key: &str) -> Result<std::fs::File> {
    std::fs::create_dir_all(dir)?;
    crate::perms::harden_dir(dir)?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(json_path(dir, key).with_extension("lock"))?;
    file.lock()?;
    Ok(file)
}

/// Read and parse the JSON record at `json_path(dir, key)`; `T::default()`
/// when no file exists yet. `corrupt` turns a parse failure into the
/// caller's own wording (the registry says "corrupt", pending-collect says
/// "unreadable") so each store keeps its own voice for the same failure.
pub(crate) fn read_json<T: Default + serde::de::DeserializeOwned>(
    dir: &Path,
    key: &str,
    corrupt: impl FnOnce(&Path, serde_json::Error) -> Error,
) -> Result<T> {
    let path = json_path(dir, key);
    if !path.exists() {
        return Ok(T::default());
    }
    let raw = std::fs::read_to_string(&path)?;
    serde_json::from_str(&raw).map_err(|e| corrupt(&path, e))
}

/// Atomically, privately (0600) write the JSON record at `json_path(dir, key)`.
pub(crate) fn write_json<T: serde::Serialize>(dir: &Path, key: &str, value: &T) -> Result<()> {
    let body = serde_json::to_string_pretty(value).map_err(|e| Error::Config(e.to_string()))?;
    crate::perms::write_private(&json_path(dir, key), body.as_bytes())?;
    Ok(())
}
