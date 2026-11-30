//! Local record of request-then-collect exits: one JSON file per Safe under
//! `<state>/pending-collects/`, a sibling `.lock` serializing read-modify-write,
//! atomic private writes (shared with `packages::local_store`). Losing it is
//! tolerated: the readiness probe still finds a ready exit.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Result;
use crate::packages::local_store;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCollect {
    pub position_id: String,
    pub instruction_key: String,
    pub request_verb: String,
    pub collect_verb: String,
    pub requested_unix: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct SafeFile {
    #[serde(default)]
    records: Vec<PendingCollect>,
}

#[derive(Debug, Clone)]
pub struct PendingCollectStore {
    dir: PathBuf,
}

impl PendingCollectStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// `<state_dir>/pending-collects`.
    pub fn under(state_dir: &Path) -> Self {
        Self::new(state_dir.join("pending-collects"))
    }

    /// Serialize the complete read/modify/replace for `machine`'s record, across
    /// handles and processes.
    fn mutation_lock(&self, machine: &str) -> Result<std::fs::File> {
        local_store::mutation_lock(&self.dir, machine)
    }

    fn read(&self, machine: &str) -> Result<SafeFile> {
        local_store::read_json(&self.dir, machine, |path, e| {
            crate::Error::Config(format!(
                "pending-collect record {} is unreadable: {e}",
                path.display()
            ))
        })
    }

    fn write(&self, machine: &str, file: &SafeFile) -> Result<()> {
        local_store::write_json(&self.dir, machine, file)
    }

    pub fn list(&self, machine: &str) -> Result<Vec<PendingCollect>> {
        Ok(self.read(machine)?.records)
    }

    /// Record (or replace) the pending request for `rec.position_id`.
    pub fn record(&self, machine: &str, rec: PendingCollect) -> Result<()> {
        let _guard = self.mutation_lock(machine)?;
        let mut file = self.read(machine).unwrap_or_default();
        file.records.retain(|r| r.position_id != rec.position_id);
        file.records.push(rec);
        file.records
            .sort_by(|a, b| a.position_id.cmp(&b.position_id));
        self.write(machine, &file)
    }

    /// Clear the position's record; `true` when there was one.
    pub fn clear(&self, machine: &str, position_id: &str) -> Result<bool> {
        let _guard = self.mutation_lock(machine)?;
        let mut file = self.read(machine).unwrap_or_default();
        let before = file.records.len();
        file.records.retain(|r| r.position_id != position_id);
        if file.records.len() == before {
            return Ok(false);
        }
        self.write(machine, &file)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(pid: &str, verb: &str) -> PendingCollect {
        PendingCollect {
            position_id: pid.into(),
            instruction_key: "made-up-key".into(),
            request_verb: verb.into(),
            collect_verb: "take_out".into(),
            requested_unix: 1,
        }
    }

    #[test]
    fn a_record_is_kept_per_position_and_cleared_by_position() {
        let dir = tempfile::tempdir().unwrap();
        let s = PendingCollectStore::under(dir.path());
        assert!(s.list("demo").unwrap().is_empty());
        s.record("demo", rec("2", "ask_out")).unwrap();
        s.record("demo", rec("1", "ask_out")).unwrap();
        s.record("demo", rec("1", "ask_out_part")).unwrap();
        let got = s.list("demo").unwrap();
        assert_eq!(
            got.iter()
                .map(|r| (r.position_id.as_str(), r.request_verb.as_str()))
                .collect::<Vec<_>>(),
            vec![("1", "ask_out_part"), ("2", "ask_out")]
        );
        assert!(s.list("other").unwrap().is_empty(), "per Safe");
        assert!(s.clear("demo", "1").unwrap());
        assert!(!s.clear("demo", "1").unwrap());
        assert_eq!(s.list("demo").unwrap().len(), 1);
    }

    #[test]
    fn a_damaged_file_reads_as_an_error_and_the_next_record_replaces_it() {
        let dir = tempfile::tempdir().unwrap();
        let s = PendingCollectStore::under(dir.path());
        std::fs::create_dir_all(dir.path().join("pending-collects")).unwrap();
        std::fs::write(dir.path().join("pending-collects/demo.json"), "{not json").unwrap();
        assert!(s.list("demo").is_err());
        s.record("demo", rec("1", "ask_out")).unwrap();
        assert_eq!(s.list("demo").unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private_and_the_name_is_tame() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let s = PendingCollectStore::under(dir.path());
        s.record("my safe/../x", rec("1", "ask_out")).unwrap();
        let f = dir.path().join("pending-collects/my_safe____x.json");
        assert_eq!(
            std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(
            dir.path()
                .join("pending-collects/my_safe____x.lock")
                .exists()
        );
    }
}
