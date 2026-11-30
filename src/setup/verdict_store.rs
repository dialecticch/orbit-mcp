//! The last `verify_setup` verdict, shared by every Orbit process on this machine.
//!
//! Each run writes its verdict to `<state dir>/setup-verdicts/<safe name>.json`
//! (atomic replace) with the time it was made and what it covers: chain, Safe,
//! module and instruction root. A reader takes the freshest of its own in-memory
//! verdict and the disk one, and uses the disk one only when it covers what this
//! process has configured now.
//!
//! The age limit is NOT applied here: the chosen verdict still goes through
//! [`super::carried_verdict`], which owns the freshness rules.

use super::Verdict;
use alloy::primitives::{Address, B256};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The folder under the state dir that holds one file per Safe.
pub const DIR: &str = "setup-verdicts";

/// What a verdict was produced for. A stored verdict is only read back for
/// the identical scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub machine: String,
    pub chain: String,
    pub safe: Address,
    pub module: Address,
    /// The instruction root `verify_setup` checked against.
    pub root: B256,
}

/// One stored verdict: its scope and the verdict itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stored {
    pub scope: Scope,
    pub ready: bool,
    pub at_unix: i64,
    #[serde(default)]
    pub unsatisfied: Vec<String>,
    #[serde(default)]
    pub third_party: Vec<(String, String, Option<String>)>,
}

impl Stored {
    pub fn new(scope: Scope, v: &Verdict) -> Self {
        Self {
            scope,
            ready: v.ready,
            at_unix: v.at_unix,
            unsatisfied: v.unsatisfied.clone(),
            third_party: v.third_party.clone(),
        }
    }

    pub fn verdict(&self) -> Verdict {
        Verdict {
            ready: self.ready,
            at_unix: self.at_unix,
            unsatisfied: self.unsatisfied.clone(),
            third_party: self.third_party.clone(),
        }
    }
}

/// The file for one Safe name. Names made only of letters, digits, `-` and
/// `_` are used as they are; anything else is hex-encoded, so a name can
/// never reach outside the folder.
pub fn path(state_dir: &Path, machine: &str) -> PathBuf {
    let plain = !machine.is_empty()
        && machine
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let file = if plain {
        format!("{machine}.json")
    } else {
        format!("x-{}.json", alloy::hex::encode(machine.as_bytes()))
    };
    state_dir.join(DIR).join(file)
}

/// Write a verdict, replacing the previous one atomically (temp file in the
/// same folder, then rename), so a reader sees the old record or the new
/// one, never half of either.
pub fn write(state_dir: &Path, stored: &Stored) -> std::io::Result<()> {
    use std::io::Write;
    let path = path(state_dir, &stored.scope.machine);
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("verdict path has no folder"))?;
    std::fs::create_dir_all(dir)?;
    let body = serde_json::to_vec_pretty(stored).map_err(std::io::Error::other)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&body)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path).map_err(|e| e.error)?;
    // Make the rename itself durable (best effort: not every platform
    // allows opening a directory for sync).
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// The stored verdict for `machine`, if there is one and it reads.
/// An unreadable or malformed file is treated as no verdict (fail closed:
/// no verdict reads as `unknown`).
pub fn read(state_dir: &Path, machine: &str) -> Option<Stored> {
    let raw = std::fs::read(path(state_dir, machine)).ok()?;
    let stored: Stored = serde_json::from_slice(&raw).ok()?;
    (stored.scope.machine == machine).then_some(stored)
}

/// The verdict to carry: the freshest of this process's own and the stored
/// one, where the stored one counts only when it covers `current` exactly.
/// With no current scope (no root loaded here) only the process's own
/// verdict can be used.
///
/// A stored verdict dated after `now_unix` (a clock that moved, or another
/// process with a skewed clock) is dropped first: it could never be carried
/// (a negative age reads as unknown), and as "freshest" it would hide a
/// valid verdict of this process's own.
pub fn freshest(
    own: Option<&Verdict>,
    stored: Option<Stored>,
    current: Option<&Scope>,
    now_unix: i64,
) -> Option<Verdict> {
    let stored = stored
        .filter(|s| current.is_some_and(|c| *c == s.scope))
        .filter(|s| s.at_unix <= now_unix)
        .map(|s| s.verdict());
    match (own, stored) {
        (Some(o), Some(s)) if s.at_unix > o.at_unix => Some(s),
        (Some(o), _) => Some(o.clone()),
        (None, s) => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000;

    fn scope(machine: &str, root: u8) -> Scope {
        Scope {
            machine: machine.into(),
            chain: "base".into(),
            safe: Address::repeat_byte(1),
            module: Address::repeat_byte(2),
            root: B256::repeat_byte(root),
        }
    }

    fn verdict(ready: bool, at: i64) -> Verdict {
        Verdict {
            ready,
            at_unix: at,
            unsatisfied: if ready {
                vec![]
            } else {
                vec!["not_paused".into()]
            },
            third_party: vec![("a".into(), "makina".into(), None)],
        }
    }

    #[test]
    fn a_written_verdict_reads_back_whole() {
        let dir = tempfile::tempdir().unwrap();
        let s = Stored::new(scope("demo", 7), &verdict(false, 100));
        write(dir.path(), &s).unwrap();
        let back = read(dir.path(), "demo").expect("stored");
        assert_eq!(back.scope, s.scope);
        let v = back.verdict();
        assert!(!v.ready);
        assert_eq!(v.at_unix, 100);
        assert_eq!(v.unsatisfied, vec!["not_paused".to_string()]);
        assert_eq!(v.third_party.len(), 1);
        // Replacing leaves no temp files behind.
        write(
            dir.path(),
            &Stored::new(scope("demo", 7), &verdict(true, 200)),
        )
        .unwrap();
        let files: Vec<_> = std::fs::read_dir(dir.path().join(DIR)).unwrap().collect();
        assert_eq!(files.len(), 1);
        assert!(read(dir.path(), "demo").unwrap().ready);
    }

    #[test]
    fn odd_names_stay_inside_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let p = path(dir.path(), "../evil");
        assert_eq!(p.parent().unwrap(), dir.path().join(DIR));
        write(
            dir.path(),
            &Stored::new(scope("../evil", 1), &verdict(true, 1)),
        )
        .unwrap();
        assert!(read(dir.path(), "../evil").is_some());
        assert!(read(dir.path(), "evil").is_none());
    }

    #[test]
    fn a_missing_or_broken_file_is_no_verdict() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read(dir.path(), "demo").is_none());
        std::fs::create_dir_all(dir.path().join(DIR)).unwrap();
        std::fs::write(path(dir.path(), "demo"), b"{not json").unwrap();
        assert!(read(dir.path(), "demo").is_none());
    }

    #[test]
    fn the_newer_verdict_wins_whichever_process_made_it() {
        let cur = scope("demo", 7);
        let own = verdict(false, 100);
        let newer = Stored::new(cur.clone(), &verdict(true, 200));
        let older = Stored::new(cur.clone(), &verdict(true, 50));
        assert!(
            freshest(Some(&own), Some(newer), Some(&cur), NOW)
                .unwrap()
                .ready
        );
        assert!(
            !freshest(Some(&own), Some(older), Some(&cur), NOW)
                .unwrap()
                .ready
        );
        let only_disk = Stored::new(cur.clone(), &verdict(true, 10));
        assert_eq!(
            freshest(None, Some(only_disk), Some(&cur), NOW)
                .unwrap()
                .at_unix,
            10
        );
        assert!(freshest(None, None, Some(&cur), NOW).is_none());
    }

    #[test]
    fn a_future_dated_stored_verdict_never_hides_this_processs_own() {
        let cur = scope("demo", 7);
        let own = verdict(true, NOW - 10);
        let ahead = Stored::new(cur.clone(), &verdict(false, NOW + 600));
        let v = freshest(Some(&own), Some(ahead.clone()), Some(&cur), NOW).unwrap();
        assert!(v.ready);
        assert_eq!(v.at_unix, NOW - 10);
        // Alone it is no verdict at all, not a carried one.
        assert!(freshest(None, Some(ahead), Some(&cur), NOW).is_none());
        // Dated exactly now it still counts.
        let at_now = Stored::new(cur.clone(), &verdict(false, NOW));
        assert!(
            !freshest(Some(&own), Some(at_now), Some(&cur), NOW)
                .unwrap()
                .ready
        );
    }

    #[test]
    fn a_verdict_for_another_safe_module_chain_or_root_is_ignored() {
        let cur = scope("demo", 7);
        let mut others = vec![scope("demo", 8)];
        let mut s = cur.clone();
        s.safe = Address::repeat_byte(9);
        others.push(s);
        let mut s = cur.clone();
        s.module = Address::repeat_byte(9);
        others.push(s);
        let mut s = cur.clone();
        s.chain = "arbitrum".into();
        others.push(s);
        for other in others {
            let stored = Stored::new(other.clone(), &verdict(true, 200));
            assert!(
                freshest(None, Some(stored.clone()), Some(&cur), NOW).is_none(),
                "{other:?}"
            );
            // And it never displaces this process's own verdict.
            let own = verdict(false, 100);
            assert!(
                !freshest(Some(&own), Some(stored), Some(&cur), NOW)
                    .unwrap()
                    .ready
            );
        }
        // No root loaded here: nothing stored can be matched.
        let stored = Stored::new(cur.clone(), &verdict(true, 200));
        assert!(freshest(None, Some(stored), None, NOW).is_none());
    }
}
