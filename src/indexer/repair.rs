//! The repair of a position database whose damage is in the saved
//! portfolio readings (`snapshots`) only.
//!
//! The file is rebuilt beside itself: the schema is copied from
//! `sqlite_master`, then the rows of every table except `snapshots` (which is
//! created again, empty), then
//! `sqlite_sequence` (so no id is ever handed out twice), the indexes,
//! triggers and views, and `user_version`. The new file must pass the
//! integrity check and hold exactly as many rows as the old one in every
//! copied table before it takes the old file's place. The old file is kept
//! as a backup, never deleted.
//!
//! `--compact` is the same rebuild of a sound file with every table,
//! `snapshots` included, so the unused space thinning leaves is given back;
//! the same checks run and the old file is kept as `<name>.before-compact-<unix>`.
//!
//! This module only touches files. Making sure no Orbit is running is the
//! caller's job (`orbit-mcp repair-database`).
use super::integrity::{self, HISTORY_TABLE, Report};
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};

/// What the repair did, or why it changed nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The file passed its check; nothing was changed.
    Sound,
    /// Rebuilt: the damaged file is kept at `backup`.
    Repaired {
        backup: PathBuf,
        /// Rows copied, per table (every table except `snapshots`).
        copied: Vec<(String, i64)>,
    },
    /// Compacted: the old file is kept at `backup`.
    Compacted {
        backup: PathBuf,
        /// Rows copied, per table (every table).
        copied: Vec<(String, i64)>,
        /// The file's size before and after, in bytes.
        bytes_before: u64,
        bytes_after: u64,
    },
}

/// Rebuild a sound `db` with every table, giving back its unused space.
/// Refuses, changing nothing, when the file is damaged (that is `repair`).
pub fn compact(db: &Path, now_unix: i64) -> Result<Outcome, String> {
    let report = integrity::check_path(db)?;
    if !report.ok() {
        return Err(format!(
            "the file is damaged, so it wasn't compacted. {}",
            integrity::words(&report)
        ));
    }
    let bytes_before = std::fs::metadata(db).map(|m| m.len()).unwrap_or(0);
    let fresh = sibling(db, &format!("rebuild-{now_unix}"));
    let _ = std::fs::remove_file(&fresh);
    let copied = match rebuild(db, &fresh, Keep::Everything) {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&fresh);
            return Err(e);
        }
    };
    let bytes_after = std::fs::metadata(&fresh).map(|m| m.len()).unwrap_or(0);
    let backup = sibling(db, &format!("before-compact-{now_unix}"));
    swap(db, &fresh, &backup)?;
    Ok(Outcome::Compacted {
        backup,
        copied,
        bytes_before,
        bytes_after,
    })
}

/// Repair `db` in place, keeping the old file beside it as
/// `<name>.damaged-<unix>`. Refuses, changing nothing, unless the check
/// names `snapshots` and only `snapshots`.
pub fn repair(db: &Path, now_unix: i64) -> Result<Outcome, String> {
    let report = integrity::check_path(db)?;
    if report.ok() {
        return Ok(Outcome::Sound);
    }
    if !integrity::only_history(&report) {
        return Err(refusal(&report));
    }
    let fresh = sibling(db, &format!("rebuild-{now_unix}"));
    let _ = std::fs::remove_file(&fresh);
    let copied = match rebuild_without_history(db, &fresh) {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&fresh);
            return Err(e);
        }
    };
    // The new file has passed its check, so health_check stops reporting
    // the damage that was recorded in it (runtime_flags were copied over).
    if let Ok(conn) = Connection::open(&fresh) {
        let _ = conn.execute(
            "UPDATE runtime_flags SET value = 'ok' WHERE key = ?1",
            [integrity::RESULT_FLAG],
        );
    }
    let backup = sibling(db, &format!("damaged-{now_unix}"));
    swap(db, &fresh, &backup)?;
    Ok(Outcome::Repaired { backup, copied })
}

fn refusal(report: &Report) -> String {
    if report.tables.is_empty() {
        "the check couldn't tell which part of the file is damaged, so nothing was changed. \
         Keep a copy of the file and ask for help with it."
            .into()
    } else {
        format!(
            "the damage is not only in the saved portfolio history ({}), so nothing was changed. \
             Keep a copy of the file and ask for help with it.",
            report.tables.join(", ")
        )
    }
}

/// `<db>.<suffix>` in the same folder (so the final rename stays on one
/// file system).
fn sibling(db: &Path, suffix: &str) -> PathBuf {
    let mut name = db.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{suffix}"));
    db.with_file_name(name)
}

fn sidecars(db: &Path) -> [PathBuf; 2] {
    [sibling_raw(db, "-wal"), sibling_raw(db, "-shm")]
}

fn sibling_raw(db: &Path, suffix: &str) -> PathBuf {
    let mut name = db.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    db.with_file_name(name)
}

/// Give the damaged file its second name, `backup`, while `db` keeps the first: a crash
/// before the rebuilt file is in place then never leaves the path empty, which the next
/// start would fill with a new, empty history. Where the disk can't give a file two names
/// it is moved, as before.
fn keep_as(db: &Path, backup: &Path) -> std::io::Result<()> {
    std::fs::hard_link(db, backup).or_else(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            return Err(e);
        }
        std::fs::rename(db, backup)
    })
}

/// Keep the damaged file as `backup` (its `-wal`/`-shm` move there), then put the rebuilt
/// file in its place in one step. If that fails, the original is back as it was.
fn swap(db: &Path, fresh: &Path, backup: &Path) -> Result<(), String> {
    keep_as(db, backup).map_err(|e| {
        format!("the damaged file couldn't be moved aside ({e}); nothing was changed")
    })?;
    for (from, to) in sidecars(db).into_iter().zip(sidecars(backup)) {
        if from.exists() {
            let _ = std::fs::rename(&from, &to);
        }
    }
    if let Err(e) = std::fs::rename(fresh, db) {
        // Renaming one name of a file onto its other does nothing, so the extra one goes.
        if db.exists() {
            let _ = std::fs::remove_file(backup);
        } else {
            let _ = std::fs::rename(backup, db);
        }
        for (from, to) in sidecars(backup).into_iter().zip(sidecars(db)) {
            if from.exists() {
                let _ = std::fs::rename(&from, &to);
            }
        }
        return Err(format!(
            "the rebuilt file couldn't be put in place ({e}); the original is back where it was"
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(db, std::fs::Permissions::from_mode(0o600));
        // The kept backup holds every table too.
        let _ = std::fs::set_permissions(backup, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Create `path` new (O_EXCL), refusing a symlink (O_NOFOLLOW), with
/// mode 0600.
fn create_private(path: &Path) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path).map(|_| ())
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A `file:` URI for opening `path` read-only through ATTACH.
fn read_only_uri(path: &Path) -> String {
    let mut out = String::from("file:");
    for c in path.to_string_lossy().chars() {
        match c {
            '%' => out.push_str("%25"),
            '?' => out.push_str("%3f"),
            '#' => out.push_str("%23"),
            c => out.push(c),
        }
    }
    out.push_str("?mode=ro");
    out
}

/// Build `fresh` from `src` without the rows of `snapshots`, then verify it:
/// the integrity check passes and every copied table holds as many rows as
/// in `src`. Returns the copied row counts. `src` is opened read-only.
pub fn rebuild_without_history(src: &Path, fresh: &Path) -> Result<Vec<(String, i64)>, String> {
    rebuild(src, fresh, Keep::AllButHistory)
}

/// Which rows a rebuild copies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keep {
    /// Every table but `snapshots` (the repair).
    AllButHistory,
    /// Every table (`--compact`).
    Everything,
}

fn rebuild(src: &Path, fresh: &Path, keep: Keep) -> Result<Vec<(String, i64)>, String> {
    let copies = |t: &&&str| keep == Keep::Everything || **t != HISTORY_TABLE;
    let fail = |what: &str, e: rusqlite::Error| format!("{what} failed ({e})");
    // The new file (every table: audit, spending, mandates) is
    // created first, exclusively, never through a symlink, owner-only;
    // SQLite then opens that empty file.
    create_private(fresh).map_err(|e| format!("creating the new file failed ({e})"))?;
    let conn = Connection::open_with_flags(
        fresh,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(|e| fail("creating the new file", e))?;
    conn.execute("ATTACH DATABASE ?1 AS old", [read_only_uri(src)])
        .map_err(|e| fail("opening the damaged file", e))?;

    let schema: Vec<(String, String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT type, name, sql FROM old.sqlite_master \
                 WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY rowid",
            )
            .map_err(|e| fail("reading the schema", e))?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .and_then(|rows| rows.collect())
            .map_err(|e| fail("reading the schema", e))?
    };
    let tables: Vec<&str> = schema
        .iter()
        .filter(|(kind, _, _)| kind == "table")
        .map(|(_, name, _)| name.as_str())
        .collect();
    let user_version: i64 = conn
        .query_row("PRAGMA old.user_version", [], |r| r.get(0))
        .map_err(|e| fail("reading the schema version", e))?;

    // The rows are copied exactly as they are, in schema order; foreign keys
    // would only refuse a row the old file already held.
    conn.execute_batch("PRAGMA foreign_keys = OFF; BEGIN")
        .map_err(|e| fail("starting the copy", e))?;
    // 1. Tables.
    for (kind, name, sql) in &schema {
        if kind == "table" {
            conn.execute_batch(sql)
                .map_err(|e| fail(&format!("creating table {name}"), e))?;
        }
    }
    // 2. Rows of every table except the readings.
    for name in tables.iter().filter(copies) {
        let q = quote(name);
        conn.execute(&format!("INSERT INTO main.{q} SELECT * FROM old.{q}"), [])
            .map_err(|e| fail(&format!("copying table {name}"), e))?;
    }
    // 3. sqlite_sequence, as it was (the readings' counter included, so a
    //    new reading never reuses an old id).
    let has_seq = |db: &str| -> bool {
        conn.query_row(
            &format!("SELECT 1 FROM {db}.sqlite_master WHERE name = 'sqlite_sequence'"),
            [],
            |_| Ok(()),
        )
        .is_ok()
    };
    if has_seq("old") && has_seq("main") {
        conn.execute_batch(
            "DELETE FROM main.sqlite_sequence; \
             INSERT INTO main.sqlite_sequence (name, seq) SELECT name, seq FROM old.sqlite_sequence;",
        )
        .map_err(|e| fail("copying the id counters", e))?;
    }
    // 4. Indexes, triggers and views.
    for (kind, name, sql) in &schema {
        if kind != "table" {
            conn.execute_batch(sql)
                .map_err(|e| fail(&format!("creating {kind} {name}"), e))?;
        }
    }
    // 5. user_version.
    conn.execute_batch(&format!("PRAGMA main.user_version = {user_version}"))
        .map_err(|e| fail("setting the schema version", e))?;
    conn.execute_batch("COMMIT")
        .map_err(|e| fail("finishing the copy", e))?;

    // Verify before anything is swapped.
    let mut copied = Vec::new();
    for name in tables.iter().filter(copies) {
        let q = quote(name);
        let count = |db: &str| -> Result<i64, String> {
            conn.query_row(&format!("SELECT COUNT(*) FROM {db}.{q}"), [], |r| r.get(0))
                .map_err(|e| fail(&format!("counting table {name}"), e))
        };
        let (was, now) = (count("old")?, count("main")?);
        if was != now {
            return Err(format!(
                "table {name} has {now} rows in the rebuilt file but {was} in the old one; \
                 nothing was changed"
            ));
        }
        copied.push((name.to_string(), now));
    }
    conn.execute_batch("DETACH DATABASE old")
        .map_err(|e| fail("closing the damaged file", e))?;
    let check = integrity::check(&conn).map_err(|e| fail("checking the rebuilt file", e))?;
    if !check.ok() {
        return Err(format!(
            "the rebuilt file didn't pass its integrity check ({}); nothing was changed",
            check.problems.join("; ")
        ));
    }
    Ok(copied)
}

#[cfg(test)]
#[path = "repair_tests.rs"]
mod tests;

#[cfg(test)]
mod swap_tests {
    use super::*;

    fn text(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn the_history_file_is_never_missing_during_a_swap() {
        let dir = tempfile::tempdir().unwrap();
        let (db, fresh, backup) = (
            dir.path().join("p.db"),
            dir.path().join("p.db.new"),
            dir.path().join("p.db.damaged-1"),
        );
        std::fs::write(&db, "old").unwrap();
        std::fs::write(&fresh, "new").unwrap();
        // The step a crash could interrupt: both names hold the file.
        keep_as(&db, &backup).unwrap();
        assert_eq!((text(&db), text(&backup)), ("old".into(), "old".into()));
        // A backup that is already there is never overwritten.
        assert!(keep_as(&db, &backup).is_err());
        std::fs::remove_file(&backup).unwrap();

        std::fs::write(dir.path().join("p.db-wal"), "wal").unwrap();
        swap(&db, &fresh, &backup).unwrap();
        assert_eq!((text(&db), text(&backup)), ("new".into(), "old".into()));
        assert_eq!(text(&dir.path().join("p.db.damaged-1-wal")), "wal");
        assert!(!dir.path().join("p.db-wal").exists());
    }

    #[test]
    fn a_swap_that_fails_leaves_the_original_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (db, backup) = (dir.path().join("p.db"), dir.path().join("p.db.damaged-1"));
        std::fs::write(&db, "old").unwrap();
        std::fs::write(dir.path().join("p.db-wal"), "wal").unwrap();
        assert!(swap(&db, &dir.path().join("missing"), &backup).is_err());
        assert_eq!(text(&db), "old");
        assert_eq!(text(&dir.path().join("p.db-wal")), "wal");
        assert!(!backup.exists());
    }
}
