//! SQLite's own `quick_check` of Orbit's position database, with the
//! tables its problems name, and the plain sentence that points to the
//! repair. Read only: it never changes the database.
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

/// What the check found.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Report {
    /// SQLite's own lines; empty when the database is sound.
    pub problems: Vec<String>,
    /// The tables (or their indexes' tables) the problems name, if known.
    pub tables: Vec<String>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }
}

/// How many problem lines are asked for: SQLite's own default for the
/// pragma (`PRAGMA quick_check` with no argument stops at 100).
const MAX_PROBLEMS: u32 = 100;

pub fn check(conn: &Connection) -> rusqlite::Result<Report> {
    // The map is read first, while the file reads cleanly: a lookup made
    // after the check has run into damage can fail.
    let schema = match schema_or_damage(Schema::read(conn))? {
        Ok(schema) => schema,
        Err(damaged) => return Ok(damaged),
    };
    let mut stmt = conn.prepare(&format!("PRAGMA quick_check({MAX_PROBLEMS})"))?;
    let mut rows = stmt.query([])?;
    let mut read = Vec::new();
    loop {
        match rows.next() {
            Ok(Some(row)) => read.push(row.get::<_, String>(0)),
            Ok(None) => break,
            Err(e) => {
                read.push(Err(e));
                break;
            }
        }
    }
    report_from(&schema, read)
}

/// Whether SQLite says the file itself is damaged (not busy, I/O or
/// permissions).
fn is_damage(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _)
        if matches!(f.code, rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase))
}

/// The map as read: a map that can't be read because the file is damaged
/// is damage (never silent), named to no table, so nothing is repaired; any
/// other failure means the check couldn't run.
pub(crate) fn schema_or_damage(
    read: rusqlite::Result<Schema>,
) -> rusqlite::Result<Result<Schema, Report>> {
    match read {
        Ok(schema) => Ok(Ok(schema)),
        Err(e) if is_damage(&e) => {
            let message = match e {
                rusqlite::Error::SqliteFailure(_, Some(m)) => m,
                _ => "database disk image is malformed".into(),
            };
            Ok(Err(Report {
                problems: vec![message],
                tables: Vec::new(),
            }))
        }
        Err(e) => Err(e),
    }
}

/// Every table's and index's root page, and every index's table, read
/// from `sqlite_master` before the check.
pub(crate) struct Schema {
    roots: Vec<(i64, String)>,
    indexes: Vec<(String, String)>,
}

impl Schema {
    pub(crate) fn read(conn: &Connection) -> rusqlite::Result<Self> {
        let mut stmt = conn.prepare(
            "SELECT type, name, tbl_name, rootpage FROM sqlite_master \
             WHERE type IN ('table', 'index')",
        )?;
        let mut roots = Vec::new();
        let mut indexes = Vec::new();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let (kind, name, table, root): (String, String, String, Option<i64>) =
                (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
            if let Some(root) = root.filter(|r| *r > 0) {
                roots.push((root, table.clone()));
            }
            if kind == "index" {
                indexes.push((name, table));
            }
        }
        Ok(Self { roots, indexes })
    }
}

/// The report from the check's rows as read, in order. Every row read is
/// kept: damage that stops the check part way (an error after some rows)
/// adds its message to them, never replaces them. An error before anything
/// was found is damage only when SQLite says the file is damaged; any other
/// means the check couldn't run.
pub(crate) fn report_from(
    schema: &Schema,
    rows: Vec<rusqlite::Result<String>>,
) -> rusqlite::Result<Report> {
    let mut problems: Vec<String> = Vec::new();
    for row in rows {
        match row {
            Ok(line) if line == "ok" => {}
            Ok(line) => problems.push(line),
            Err(e) if is_damage(&e) => problems.push(match e {
                rusqlite::Error::SqliteFailure(_, Some(m)) => m,
                _ => "database disk image is malformed".into(),
            }),
            Err(e) if !problems.is_empty() => problems.push(e.to_string()),
            Err(e) => return Err(e),
        }
    }
    let mut tables = Vec::new();
    for line in &problems {
        if let Some(t) = table_of(schema, line)
            && !tables.contains(&t)
        {
            tables.push(t);
        }
    }
    Ok(Report { problems, tables })
}

/// The table a `quick_check` line is about: `Tree <rootpage>` resolved
/// through the map read before the check, or an index named in the line
/// resolved to its table.
fn table_of(schema: &Schema, line: &str) -> Option<String> {
    let root = line
        .split("Tree ")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse::<i64>().ok());
    if let Some(root) = root {
        return schema
            .roots
            .iter()
            .find(|(r, _)| *r == root)
            .map(|(_, t)| t.clone());
    }
    schema
        .indexes
        .iter()
        .find(|(index, _)| line.contains(index.as_str()))
        .map(|(_, table)| table.clone())
}

/// The check on a database file, opened read-only (never created).
pub fn check_path(path: &Path) -> Result<Report, String> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| format!("{} couldn't be opened", path.display()))?;
    check(&conn).map_err(|e| format!("the check couldn't run ({e})"))
}

/// The flags the upgrade check keeps: the build it last checked for,
/// and its result (`ok` or the sentence), so health_check can say it.
pub const CHECKED_BUILD_FLAG: &str = "integrity_checked_build";
pub const RESULT_FLAG: &str = "integrity_result";

/// Once per build (the first start after an upgrade), run the check
/// and keep its result. Returns the sentence when it found damage.
pub fn check_on_upgrade(store: &crate::indexer::store::IndexerStore) -> Option<String> {
    if store.get_flag(CHECKED_BUILD_FLAG).ok().flatten().as_deref() == Some(crate::BUILD_IDENTITY) {
        return None;
    }
    let report = store.quick_check().ok()?;
    let result = if report.ok() {
        "ok".to_string()
    } else {
        words(&report)
    };
    let _ = store.set_flag(RESULT_FLAG, &result);
    let _ = store.set_flag(CHECKED_BUILD_FLAG, crate::BUILD_IDENTITY);
    (!report.ok()).then_some(result)
}

/// The last upgrade check's sentence when it found damage.
pub fn last_damage(store: &crate::indexer::store::IndexerStore) -> Option<String> {
    store
        .get_flag(RESULT_FLAG)
        .ok()
        .flatten()
        .filter(|r| r != "ok")
}

/// Health_check's view. Only when a damage was recorded is the check
/// run again (a sound file is never re-read on every health_check), so a
/// repaired database stops being reported, and a damaged one stays
/// reported. Returns the sentence while the damage is still there.
pub fn current_damage(store: &crate::indexer::store::IndexerStore) -> Option<String> {
    let recorded = last_damage(store)?;
    match store.quick_check() {
        Ok(report) if report.ok() => {
            let _ = store.set_flag(RESULT_FLAG, "ok");
            None
        }
        Ok(report) => {
            let now = words(&report);
            let _ = store.set_flag(RESULT_FLAG, &now);
            Some(now)
        }
        // The check couldn't run: keep saying what was found.
        Err(_) => Some(recorded),
    }
}

/// The chat override of `[mcp] snapshot_retention_days`
/// (`set_history_retention`): a number of days or `off`. Absent: the
/// config value applies.
pub const RETENTION_FLAG: &str = "snapshot_retention";

/// The retention in force: the chat override when one is set, otherwise the
/// config value (30 days unless changed).
pub fn effective_retention(
    store: &crate::indexer::store::IndexerStore,
    config: crate::settings::SnapshotRetention,
) -> crate::settings::SnapshotRetention {
    store
        .get_flag(RETENTION_FLAG)
        .ok()
        .flatten()
        .and_then(|v| crate::settings::SnapshotRetention::parse(&v))
        .unwrap_or(config)
}

/// The plain sentence for the retention in force (set_history_retention).
pub fn retention_note(retention: crate::settings::SnapshotRetention) -> String {
    match retention.days() {
        Some(0) => "0 days: Orbit keeps only one portfolio reading a day, the last of each day, \
                    even for today. Readings taken since the last daily thinning stay until the \
                    next one, once a day."
            .to_string(),
        Some(d) => format!(
            "Orbit keeps every portfolio reading for {d} day{}; older readings are kept one a day.",
            if d == 1 { "" } else { "s" }
        ),
        None => "Orbit keeps every portfolio reading.".to_string(),
    }
}

/// The cutoff before which `retention_days` thins readings, at `now`.
pub fn retention_cutoff(retention_days: Option<u64>, now: i64) -> Option<i64> {
    let days = i64::try_from(retention_days?).ok()?;
    now.checked_sub(days.checked_mul(86_400)?)
}

/// The day bucket thinning keeps one reading per (the history tool's daily
/// resolution, UTC days).
pub const THIN_BUCKET_S: i64 = 86_400;

/// How often the poller thins a Safe's readings: once a day. Thinning only
/// ever acts on readings older than the retention window, so running it
/// more often would remove nothing more than a day's worth.
pub const THIN_EVERY_S: i64 = 86_400;

/// Whether a Safe last thinned at `last` is due again at `now`.
pub fn thin_due(last: Option<i64>, now: i64) -> bool {
    last.is_none_or(|l| now.saturating_sub(l) >= THIN_EVERY_S)
}

/// The database file's size and its unused space (free-list pages
/// times the page size), in bytes. Read from SQLite's own counters; nothing
/// is changed.
pub fn file_space(conn: &Connection) -> rusqlite::Result<(u64, u64)> {
    let get = |p: &str| conn.query_row(&format!("PRAGMA {p}"), [], |r| r.get::<_, i64>(0));
    let page = get("page_size")?.max(0) as u64;
    let pages = get("page_count")?.max(0) as u64;
    let free = get("freelist_count")?.max(0) as u64;
    Ok((pages * page, free * page))
}

/// The same, for a file opened read-only (doctor).
pub fn file_space_path(path: &Path) -> Result<(u64, u64), String> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| format!("{} couldn't be opened", path.display()))?;
    file_space(&conn).map_err(|e| format!("its size couldn't be read ({e})"))
}

fn megabytes(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 10.0 {
        format!("{mb:.0} MB")
    } else if mb >= 0.1 {
        format!("{mb:.1} MB")
    } else {
        "less than 0.1 MB".into()
    }
}

/// health_check and owner text raise the unused space only when it is
/// larger than the space in use; below that it isn't worth a stop.
pub fn space_worth_raising(file_bytes: u64, free_bytes: u64) -> bool {
    free_bytes > file_bytes.saturating_sub(free_bytes)
}

/// doctor always states the facts: the file's size and its unused space.
pub fn space_facts(file_bytes: u64, free_bytes: u64) -> String {
    format!(
        "Orbit's history file is {} with {} unused space.",
        megabytes(file_bytes),
        if free_bytes == 0 {
            "no".to_string()
        } else {
            format!("{} of", megabytes(free_bytes))
        }
    )
}

/// The sentence for health_check and owner text, only when the unused space
/// is larger than the space in use. `None` otherwise.
pub fn space_words(file_bytes: u64, free_bytes: u64) -> Option<String> {
    (free_bytes > 0 && space_worth_raising(file_bytes, free_bytes)).then(|| {
        format!(
            "Orbit's history file is {} and has {} of unused space; stop Orbit and run \
             `{REPAIR_COMMAND} --compact` to reclaim it.",
            megabytes(file_bytes),
            megabytes(free_bytes)
        )
    })
}

/// Where the repair is written down.
pub const REPAIR_GUIDE: &str = "docs/operations.md, \"Repair a damaged position database\"";

/// The command that repairs it.
pub const REPAIR_COMMAND: &str = "orbit-mcp repair-database";

/// The sentence for `doctor`, `health_check` and the upgrade check.
pub fn words(report: &Report) -> String {
    if report.ok() {
        return "Orbit's position database passed its integrity check.".into();
    }
    let which = if report.tables.is_empty() {
        "part of it".to_string()
    } else {
        format!(
            "the {} table{}",
            report.tables.join(", "),
            if report.tables.len() == 1 { "" } else { "s" }
        )
    };
    if only_history(report) {
        return format!(
            "Orbit's saved portfolio history is damaged ({which}). Nothing on chain is affected, \
             and Orbit's records of actions, spending and mandates are kept. Stop Orbit, then run \
             `{REPAIR_COMMAND}`: it keeps the damaged file as a backup and rebuilds the rest \
             without the past readings. See {REPAIR_GUIDE}."
        );
    }
    format!(
        "Orbit's position database is damaged ({which}). Stop Orbit and keep a copy of the file \
         before changing anything, then follow {REPAIR_GUIDE}."
    )
}

/// The damage is in the saved portfolio readings only, which the repair
/// can rebuild without touching anything else.
pub fn only_history(report: &Report) -> bool {
    !report.ok() && !report.tables.is_empty() && report.tables.iter().all(|t| t == HISTORY_TABLE)
}

/// The one table the repair leaves behind: past portfolio readings.
pub const HISTORY_TABLE: &str = "snapshots";

#[cfg(test)]
#[path = "integrity_tests.rs"]
mod tests;
