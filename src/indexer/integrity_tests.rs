//! The check names a sound database as sound, finds damage, names the
//! table its lines are about, and never changes or creates the file.
use super::*;

fn store(dir: &std::path::Path) -> std::path::PathBuf {
    let db = dir.join("positions.db");
    let s = crate::indexer::store::IndexerStore::open(&db).unwrap();
    assert!(s.quick_check().unwrap().ok());
    db
}

#[test]
fn a_sound_database_passes() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(dir.path());
    let r = check_path(&db).unwrap();
    assert!(r.ok(), "{r:?}");
    assert_eq!(
        words(&r),
        "Orbit's position database passed its integrity check."
    );
}

#[test]
fn damage_is_found_and_said_plainly() {
    use std::io::{Seek, SeekFrom, Write};
    let dir = tempfile::tempdir().unwrap();
    let db = store(dir.path());
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
    }
    let root: i64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT rootpage FROM sqlite_master WHERE name = 'snapshots'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let page: u64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("PRAGMA page_size", [], |r| r.get(0))
        .unwrap();
    // Garbage in the table's root page header.
    let mut f = std::fs::OpenOptions::new().write(true).open(&db).unwrap();
    f.seek(SeekFrom::Start((root as u64 - 1) * page)).unwrap();
    f.write_all(&[0xff; 12]).unwrap();
    drop(f);
    let r = check_path(&db).unwrap();
    assert!(!r.ok(), "{r:?}");
    let w = words(&r);
    assert!(
        w.contains("damaged") && w.contains("Stop Orbit") && w.contains(REPAIR_GUIDE),
        "{w}"
    );
}

#[test]
fn problem_lines_name_their_table() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(dir.path());
    let conn = rusqlite::Connection::open(&db).unwrap();
    let root: i64 = conn
        .query_row(
            "SELECT rootpage FROM sqlite_master WHERE name = 'snapshots'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let schema = Schema::read(&conn).unwrap();
    assert_eq!(
        table_of(
            &schema,
            &format!("*** in database main ***\nTree {root} page 7 cell 2: Rowid 9 out of order")
        )
        .as_deref(),
        Some("snapshots")
    );
    assert_eq!(
        table_of(&schema, "row 1 missing from index idx_snapshots_machine_ts").as_deref(),
        Some("snapshots")
    );
    assert_eq!(table_of(&schema, "something else"), None);
}

fn corrupt() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
        Some("database disk image is malformed".into()),
    )
}

/// Damage found in `snapshots` before the check stops with an error keeps
/// the rows read so far, so the one repair command is still offered.
#[test]
fn damage_that_stops_the_check_keeps_what_it_found() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(dir.path());
    let conn = rusqlite::Connection::open(&db).unwrap();
    let schema = Schema::read(&conn).unwrap();
    let root = schema
        .roots
        .iter()
        .find(|(_, t)| t == HISTORY_TABLE)
        .unwrap()
        .0;
    for stop in [
        corrupt(),
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY), None),
    ] {
        let r = report_from(
            &schema,
            vec![
                Ok(format!(
                    "*** in database main ***\nTree {root} page 94 cell 0: Offset 65535 out of range"
                )),
                Err(stop),
            ],
        )
        .unwrap();
        assert_eq!(r.problems.len(), 2, "{r:?}");
        assert_eq!(r.tables, vec![HISTORY_TABLE.to_string()]);
        assert!(only_history(&r));
        assert!(words(&r).contains(REPAIR_COMMAND), "{}", words(&r));
    }
    // Damage with nothing attributed still refuses: no repair command.
    let r = report_from(&schema, vec![Err(corrupt())]).unwrap();
    assert!(!r.ok() && r.tables.is_empty() && !only_history(&r));
    assert!(!words(&r).contains(REPAIR_COMMAND));
    // An error before anything was found that isn't damage: the check
    // didn't run.
    assert!(
        report_from(
            &schema,
            vec![Err(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                None,
            ))]
        )
        .is_err()
    );
}

/// The map is read before the check. When the file is too damaged for it to
/// be read, that is damage named to no table (never silent, and nothing is
/// repaired); when it can't be read for any other reason (busy, I/O,
/// permissions), the check didn't run.
#[test]
fn a_map_that_cant_be_read_means_the_check_didnt_run() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(dir.path());
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
    }
    // The schema's own page (page 1's b-tree header, at byte 100) no longer
    // reads as a b-tree page, so the map can't be read.
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = std::fs::OpenOptions::new().write(true).open(&db).unwrap();
        f.seek(SeekFrom::Start(100)).unwrap();
        f.write_all(&[0xff; 8]).unwrap();
    }
    let conn =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let r = check(&conn).unwrap();
    assert!(!r.ok(), "damage is never silent");
    assert!(r.tables.is_empty() && !only_history(&r), "{r:?}");
    assert!(!words(&r).contains(REPAIR_COMMAND), "{}", words(&r));
    // Not damage: the check couldn't run.
    let busy =
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY), None);
    assert!(schema_or_damage(Err(busy)).is_err());
    let notadb = rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_NOTADB),
        None,
    );
    assert!(matches!(schema_or_damage(Err(notadb)), Ok(Err(ref r)) if r.tables.is_empty()));
}

#[test]
fn the_check_never_creates_a_file_and_the_words_name_every_table() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("absent.db");
    assert!(check_path(&missing).is_err());
    assert!(!missing.exists());
    let r = Report {
        problems: vec!["x".into()],
        tables: vec!["snapshots".into(), "events".into()],
    };
    assert!(words(&r).contains("the snapshots, events tables"));
    let unknown = Report {
        problems: vec!["x".into()],
        tables: vec![],
    };
    assert!(words(&unknown).contains("(part of it)"));
}
