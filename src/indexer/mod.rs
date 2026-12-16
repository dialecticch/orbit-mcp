//! SQLite-backed event indexer for `PositionManaged` events.
//!
//! Schema, checkpoint table, `reset` operation and event sync.

#[cfg(test)]
mod deploy_floor_tests;
pub mod event_sync;
pub mod integrity;
pub mod repair;
#[cfg(test)]
mod retention_tests;
pub mod store;
pub mod sync_stuck;
#[cfg(test)]
mod sync_stuck_tests;

pub use store::{
    BleedObsRow, BreakerTripRow, CorePoint, EventRow, ExecutionRow, IndexerStore, InterfaceRow,
    MandateProposal, PendingConfirmation, PositionRow, SnapshotRow, SpendRow, UnresolvedActivation,
};

/// The rehearsal ledger: a separate store, beside the live index, that a
/// fork run reads and writes instead of the live one.
pub fn rehearsal_db_path(index_db: &std::path::Path) -> std::path::PathBuf {
    index_db.with_file_name("rehearsals.db")
}

/// The rehearsal ledger's path, refused when it is the live index itself
/// (same name, in any case, or a link to it): fork writes would then land in
/// the live ledger while every check believed the two were separate.
pub fn separate_rehearsal_db_path(index_db: &std::path::Path) -> crate::Result<std::path::PathBuf> {
    let practice = rehearsal_db_path(index_db);
    let same_name = index_db
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("rehearsals.db"));
    let same_file = matches!(
        (std::fs::canonicalize(index_db), std::fs::canonicalize(&practice)),
        (Ok(a), Ok(b)) if a == b
    );
    if same_name || same_file {
        return Err(crate::Error::Config(format!(
            "`[mcp] position_index_db` is set to {}, the file Orbit keeps for practice runs. \
             Choose another file name (the default is positions.db) and start Orbit again.",
            index_db.display()
        )));
    }
    Ok(practice)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The live index may never be the practice file.
    #[test]
    fn the_live_index_can_never_be_the_practice_ledger() {
        let dir = tempfile::tempdir().unwrap();
        assert!(separate_rehearsal_db_path(&dir.path().join("positions.db")).is_ok());
        for name in ["rehearsals.db", "Rehearsals.DB"] {
            let err = separate_rehearsal_db_path(&dir.path().join(name))
                .unwrap_err()
                .to_string();
            assert!(err.contains("position_index_db"), "{err}");
        }
        #[cfg(unix)]
        {
            let real = dir.path().join("rehearsals.db");
            std::fs::write(&real, b"").unwrap();
            let link = dir.path().join("positions.db");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(
                separate_rehearsal_db_path(&link).is_err(),
                "a link to it too"
            );
        }
    }
}
