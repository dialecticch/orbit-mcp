//! The repair rebuilds a database whose damage is in `snapshots`
//! only, keeps every other table exactly, keeps the damaged file, and
//! refuses anything else. Thinning, too, leaves the decision-bearing tables
//! exactly as they were.
use super::*;
use crate::indexer::store::{IndexerStore, SnapshotRow};
use rusqlite::types::Value;

/// The tables Orbit decides from, which nothing here may change.
const PROTECTED: &[&str] = &[
    "operations",
    "operation_attempts",
    "pending_confirmations",
    "policy_spend",
    "policy_reservations",
    "breaker_trips",
    "mandate_proposals",
    "mandate_proposal_metadata",
    "mandate_activation_journal",
    "events",
    "executions",
    "bleed_observations",
    "bridge_absence",
];

fn tables(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' \
             AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// Three rows in every table but `snapshots`, values chosen by column type.
fn fill_every_table(conn: &Connection) {
    conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
    for t in tables(conn) {
        if t == HISTORY_TABLE {
            continue;
        }
        let cols: Vec<(String, String)> = conn
            .prepare(&format!("PRAGMA table_info({})", quote(&t)))
            .unwrap()
            .query_map([], |r| Ok((r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        for i in 0..3i64 {
            let values: Vec<Value> = cols
                .iter()
                .enumerate()
                .map(|(c, (name, ty))| {
                    let ty = ty.to_ascii_uppercase();
                    if ty.contains("INT") {
                        Value::Integer(i + 1 + c as i64 * 100)
                    } else if ty.contains("REAL") {
                        Value::Real(i as f64 + 0.5)
                    } else if ty.contains("BLOB") {
                        Value::Blob(vec![i as u8, 7])
                    } else {
                        Value::Text(format!("{t}-{name}-{i}"))
                    }
                })
                .collect();
            let names: Vec<String> = cols.iter().map(|(n, _)| quote(n)).collect();
            let marks: Vec<String> = (1..=cols.len()).map(|n| format!("?{n}")).collect();
            conn.execute(
                &format!(
                    "INSERT INTO {} ({}) VALUES ({})",
                    quote(&t),
                    names.join(", "),
                    marks.join(", ")
                ),
                rusqlite::params_from_iter(values),
            )
            .unwrap_or_else(|e| panic!("filling {t}: {e}"));
        }
    }
}

/// Every row of `table`, every column, in rowid order, plus its schema.
fn dump(db: &Path, table: &str) -> (String, Vec<Vec<Value>>) {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name = ?1",
            [table],
            |r| r.get(0),
        )
        .unwrap();
    let mut stmt = conn
        .prepare(&format!("SELECT * FROM {} ORDER BY rowid", quote(table)))
        .unwrap();
    let n = stmt.column_count();
    let rows = stmt
        .query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect())
        .unwrap()
        .map(Result::unwrap)
        .collect();
    (sql, rows)
}

fn snapshot(machine: &str, ts: i64) -> SnapshotRow {
    SnapshotRow {
        machine: machine.into(),
        block: ts as u64,
        ts_unix: ts,
        nav: format!("{ts}"),
        nav_currency: "USD".into(),
        positions_json: "[]".repeat(200),
        balances_json: "[]".into(),
        guardrails_json: "{}".into(),
        warnings_json: "[]".into(),
        nav_decimals: Some(6),
    }
}

/// A full store: every table filled, and enough readings that `snapshots`
/// spans many pages.
fn full_store(dir: &Path) -> PathBuf {
    let db = dir.join("positions.db");
    let s = IndexerStore::open(&db).unwrap();
    for i in 0..400 {
        s.insert_snapshot(&snapshot("m", i * 3_600)).unwrap();
    }
    drop(s);
    let conn = Connection::open(&db).unwrap();
    fill_every_table(&conn);
    conn.execute_batch("PRAGMA user_version = 7; PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    db
}

fn damage_snapshots(db: &Path) {
    use std::io::{Seek, SeekFrom, Write};
    let conn = Connection::open(db).unwrap();
    let root: i64 = conn
        .query_row(
            "SELECT rootpage FROM sqlite_master WHERE name = 'snapshots'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let page: u64 = conn
        .query_row("PRAGMA page_size", [], |r| r.get(0))
        .unwrap();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    drop(conn);
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(db)
        .unwrap();
    // The root is an interior page (0x05); bytes 8..12 of its header are its
    // right-most child, a leaf holding readings.
    let mut header = [0u8; 12];
    f.seek(SeekFrom::Start((root as u64 - 1) * page)).unwrap();
    std::io::Read::read_exact(&mut f, &mut header).unwrap();
    assert_eq!(header[0], 0x05, "snapshots should span several pages");
    let leaf = u32::from_be_bytes(header[8..12].try_into().unwrap()) as u64;
    // Its first cell pointers now point past the page, as a torn write
    // leaves them.
    f.seek(SeekFrom::Start((leaf - 1) * page + 8)).unwrap();
    f.write_all(&[0xff; 4]).unwrap();
}

fn counts(db: &Path) -> Vec<(String, i64)> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    tables(&conn)
        .into_iter()
        .filter(|t| t != HISTORY_TABLE)
        .map(|t| {
            let n = conn
                .query_row(&format!("SELECT COUNT(*) FROM {}", quote(&t)), [], |r| {
                    r.get(0)
                })
                .unwrap();
            (t, n)
        })
        .collect()
}

#[test]
fn every_protected_table_exists_in_the_schema() {
    let dir = tempfile::tempdir().unwrap();
    let db = full_store(dir.path());
    let conn = Connection::open(&db).unwrap();
    let all = tables(&conn);
    for t in PROTECTED {
        assert!(
            all.iter().any(|a| a == t),
            "{t} is not in the schema: {all:?}"
        );
    }
}

#[test]
fn the_rebuild_keeps_every_table_but_the_readings() {
    let dir = tempfile::tempdir().unwrap();
    let db = full_store(dir.path());
    let before = counts(&db);
    assert!(before.iter().all(|(_, n)| *n == 3), "{before:?}");
    let fresh = dir.path().join("fresh.db");
    let mut copied = rebuild_without_history(&db, &fresh).unwrap();
    copied.sort();
    assert_eq!(copied, before);
    assert_eq!(counts(&fresh), before);
    let conn = Connection::open(&fresh).unwrap();
    let readings: i64 = conn
        .query_row("SELECT COUNT(*) FROM snapshots", [], |r| r.get(0))
        .unwrap();
    assert_eq!(readings, 0);
    // The schema, indexes, the id counters and user_version came across.
    let old = Connection::open(&db).unwrap();
    let schema = |c: &Connection| -> Vec<(String, String)> {
        c.prepare("SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert_eq!(schema(&conn), schema(&old));
    let seq = |c: &Connection| -> Option<i64> {
        c.query_row(
            "SELECT seq FROM sqlite_sequence WHERE name = 'snapshots'",
            [],
            |r| r.get(0),
        )
        .ok()
    };
    assert_eq!(seq(&conn), Some(400));
    assert_eq!(seq(&conn), seq(&old));
    let uv: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(uv, 7);
    // And Orbit opens it.
    drop(conn);
    let s = IndexerStore::open(&fresh).unwrap();
    assert!(s.quick_check().unwrap().ok());
}

#[test]
fn a_damaged_history_is_repaired_with_the_damaged_file_kept() {
    let dir = tempfile::tempdir().unwrap();
    let db = full_store(dir.path());
    let protected_before: Vec<_> = PROTECTED.iter().map(|t| dump(&db, t)).collect();
    damage_snapshots(&db);
    let report = integrity::check_path(&db).unwrap();
    assert_eq!(report.tables, ["snapshots"], "{report:?}");
    assert!(integrity::words(&report).contains(integrity::REPAIR_COMMAND));
    let damaged_bytes = std::fs::read(&db).unwrap();
    // A damage recorded by the upgrade check is cleared by the repair.
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO runtime_flags (key, value) VALUES (?1, 'damaged')",
            [integrity::RESULT_FLAG],
        )
        .unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
    }
    let damaged_bytes_flagged = std::fs::read(&db).unwrap();
    let before = counts(&db);
    assert_ne!(damaged_bytes, damaged_bytes_flagged);

    let Outcome::Repaired { backup, mut copied } = repair(&db, 1_700_000_000).unwrap() else {
        panic!("expected a repair");
    };
    copied.sort();
    assert_eq!(backup, dir.path().join("positions.db.damaged-1700000000"));
    assert_eq!(std::fs::read(&backup).unwrap(), damaged_bytes_flagged);
    assert!(!dir.path().join("positions.db.rebuild-1700000000").exists());
    assert_eq!(copied, before);
    assert_eq!(counts(&db), before);
    assert!(integrity::check_path(&db).unwrap().ok());
    for (t, was) in PROTECTED.iter().zip(&protected_before) {
        assert_eq!(&dump(&db, t), was, "{t} changed");
    }
    let s = IndexerStore::open(&db).unwrap();
    assert_eq!(integrity::last_damage(&s), None);
    assert_eq!(s.oldest_snapshot_ts("m").unwrap(), None);
    drop(s);
    // Sound now: a second run changes nothing.
    assert_eq!(repair(&db, 1_700_000_001).unwrap(), Outcome::Sound);
    assert!(!dir.path().join("positions.db.damaged-1700000001").exists());
}

#[test]
fn damage_elsewhere_is_refused_and_nothing_changes() {
    let dir = tempfile::tempdir().unwrap();
    let db = full_store(dir.path());
    // A report naming another table, or no table, is refused by the policy.
    for tables in [
        vec!["events".to_string()],
        vec![],
        vec!["snapshots".into(), "operations".into()],
    ] {
        let r = Report {
            problems: vec!["x".into()],
            tables,
        };
        assert!(!integrity::only_history(&r));
        assert!(refusal(&r).contains("nothing was changed"));
    }
    // A sound file is left exactly as it is.
    let bytes = std::fs::read(&db).unwrap();
    assert_eq!(repair(&db, 1).unwrap(), Outcome::Sound);
    assert_eq!(std::fs::read(&db).unwrap(), bytes);
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names
            .iter()
            .all(|n| !n.contains("damaged") && !n.contains("rebuild")),
        "{names:?}"
    );
}

#[test]
fn thinning_leaves_every_protected_table_exactly_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let db = full_store(dir.path());
    let before: Vec<_> = PROTECTED.iter().map(|t| dump(&db, t)).collect();
    let s = IndexerStore::open(&db).unwrap();
    let removed = s
        .thin_snapshots("m", 400 * 3_600, integrity::THIN_BUCKET_S)
        .unwrap();
    assert!(removed > 0);
    drop(s);
    for (t, was) in PROTECTED.iter().zip(&before) {
        assert_eq!(&dump(&db, t), was, "{t} changed");
    }
}

#[test]
fn compacting_keeps_every_table_and_row_and_gives_space_back() {
    let dir = tempfile::tempdir().unwrap();
    let db = full_store(dir.path());
    // Thinning leaves unused pages behind.
    {
        let s = IndexerStore::open(&db).unwrap();
        s.thin_snapshots("m", 400 * 3_600, integrity::THIN_BUCKET_S)
            .unwrap();
        let (_, free) = s.file_space().unwrap();
        assert!(free > 0);
        s.quick_check().unwrap();
    }
    Connection::open(&db)
        .unwrap()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    let all = |db: &Path| -> Vec<(String, (String, Vec<Vec<Value>>))> {
        let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        tables(&conn)
            .into_iter()
            .map(|t| (t.clone(), dump(db, &t)))
            .collect()
    };
    let before = all(&db);
    let old_bytes = std::fs::read(&db).unwrap();
    let Outcome::Compacted {
        backup,
        copied,
        bytes_before,
        bytes_after,
    } = compact(&db, 1_700_000_000).unwrap()
    else {
        panic!("expected a compaction");
    };
    assert_eq!(
        backup,
        dir.path().join("positions.db.before-compact-1700000000")
    );
    assert_eq!(std::fs::read(&backup).unwrap(), old_bytes);
    assert!(
        bytes_after < bytes_before,
        "{bytes_before} -> {bytes_after}"
    );
    // Every table, snapshots included, with every row and its schema.
    assert!(copied.iter().any(|(t, n)| t == "snapshots" && *n > 0));
    assert_eq!(all(&db), before);
    let s = IndexerStore::open(&db).unwrap();
    assert!(s.quick_check().unwrap().ok());
    assert_eq!(s.file_space().unwrap().1, 0);
}

#[test]
fn a_damaged_file_is_not_compacted() {
    let dir = tempfile::tempdir().unwrap();
    let db = full_store(dir.path());
    damage_snapshots(&db);
    let bytes = std::fs::read(&db).unwrap();
    let why = compact(&db, 1).unwrap_err();
    assert!(
        why.contains("wasn't compacted") && why.contains(integrity::REPAIR_COMMAND),
        "{why}"
    );
    assert_eq!(std::fs::read(&db).unwrap(), bytes);
}

/// The rebuild file is created new, owner-only, never through a
/// symlink.
#[cfg(unix)]
#[test]
fn the_rebuild_file_is_private_and_never_follows_a_symlink() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("rebuild-1");
    create_private(&p).unwrap();
    assert_eq!(
        std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // An existing file is never reused.
    assert!(create_private(&p).is_err());
    // A planted symlink is refused, and its target untouched.
    let target = dir.path().join("elsewhere");
    std::fs::write(&target, b"keep").unwrap();
    let link = dir.path().join("rebuild-2");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(create_private(&link).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"keep");
}
