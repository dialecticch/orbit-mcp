//! The activation-step ledger, one file per Safe, chain and leaf at
//! `activation-steps/<safe>/<chain_id>/<digest>.json` (mode 0600). Written
//! only by the runner (and by the feature that confirms a step's effect);
//! every read that decides whether to send fails closed.
use std::path::{Path, PathBuf};

use alloy::primitives::{Address, B256};
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// A `when` check was false or unreadable at the last look.
    WaitingForPrecondition,
    /// The operator could not pay for the transaction at the last look.
    WaitingForGas,
    /// Sent, and its receipt succeeded at `block`. Says nothing about the
    /// effect: the feature that uses the step reports that.
    Sent,
    /// Sent, and it did not succeed (`error` says why).
    Failed,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::WaitingForPrecondition => "waiting_for_precondition",
            Status::WaitingForGas => "waiting_for_gas",
            Status::Sent => "sent",
            Status::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub digest: B256,
    pub safe: Address,
    pub chain_id: u64,
    pub package_id: String,
    pub version: String,
    pub instruction_key: String,
    pub position_id: String,
    pub verb: String,
    /// The library action's qualified name the runner executes.
    pub action: String,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx: Option<B256>,
    /// The block the transaction landed in (M).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// How many times the runner sent this leaf.
    #[serde(default)]
    pub sends: u32,
    pub updated_at_ms: u64,
    /// Set by the feature that uses the step once it has read the effect itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect_confirmed_at_ms: Option<u64>,
}

fn invalid(m: impl Into<String>) -> Error {
    Error::InvalidParams(m.into())
}

pub fn dir(state: &Path, safe: Address, chain_id: u64) -> PathBuf {
    state
        .join("activation-steps")
        .join(format!("{safe:x}"))
        .join(chain_id.to_string())
}

fn path(state: &Path, safe: Address, chain_id: u64, digest: B256) -> PathBuf {
    dir(state, safe, chain_id).join(format!("{digest:x}.json"))
}

/// The record for one leaf. `Ok(None)` only when there is none; an unreadable,
/// foreign or symlinked file is an error, so a caller deciding whether to send
/// never reads "no record" from a file it couldn't read.
pub fn load(state: &Path, safe: Address, chain_id: u64, digest: B256) -> Result<Option<Record>> {
    let p = path(state, safe, chain_id, digest);
    match std::fs::symlink_metadata(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(m) if !m.is_file() || m.file_type().is_symlink() => {
            return Err(invalid("The activation record is not a regular file"));
        }
        Ok(_) => {}
    }
    let bytes = std::fs::read(&p)?;
    let r: Record = serde_json::from_slice(&bytes)
        .map_err(|e| invalid(format!("The activation record can't be read: {e}")))?;
    if r.digest != digest || r.safe != safe || r.chain_id != chain_id {
        return Err(invalid("The activation record belongs to another step"));
    }
    Ok(Some(r))
}

pub fn save(state: &Path, r: &Record) -> Result<()> {
    let p = path(state, r.safe, r.chain_id, r.digest);
    std::fs::create_dir_all(p.parent().expect("record parent"))?;
    crate::perms::write_private(
        &p,
        &serde_json::to_vec_pretty(r).map_err(|e| invalid(e.to_string()))?,
    )?;
    Ok(())
}

/// Every readable record for a Safe on a chain, newest first. For display:
/// a file that can't be read is skipped here, never guessed at.
pub fn load_all(state: &Path, safe: Address, chain_id: u64) -> Vec<Record> {
    let d = dir(state, safe, chain_id);
    if !std::fs::symlink_metadata(&d).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&d) else {
        return Vec::new();
    };
    let mut out: Vec<Record> = entries
        .filter_map(|e| {
            let name = e.ok()?.file_name();
            let digest: B256 = name.to_str()?.strip_suffix(".json")?.parse().ok()?;
            load(state, safe, chain_id, digest).ok().flatten()
        })
        .collect();
    out.sort_by_key(|r| std::cmp::Reverse(r.updated_at_ms));
    out
}

/// The feature that uses a step read its effect: record it once. Returns
/// whether the record changed.
pub fn mark_effect_confirmed(state: &Path, r: &Record, now_ms: u64) -> Result<bool> {
    if r.status != Status::Sent || r.effect_confirmed_at_ms.is_some() {
        return Ok(false);
    }
    let mut next = r.clone();
    next.effect_confirmed_at_ms = Some(now_ms);
    save(state, &next)?;
    Ok(true)
}
