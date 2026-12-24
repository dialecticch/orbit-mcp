//! Thinning keeps the last reading of each day before the cutoff,
//! exactly what the history tool samples, and touches nothing newer.
use crate::indexer::store::{IndexerStore, SnapshotRow};

fn row(machine: &str, ts: i64, nav: &str) -> SnapshotRow {
    SnapshotRow {
        machine: machine.into(),
        block: ts as u64,
        ts_unix: ts,
        nav: nav.into(),
        nav_currency: "USD".into(),
        positions_json: "[]".into(),
        balances_json: "[]".into(),
        guardrails_json: "{}".into(),
        warnings_json: "[]".into(),
        nav_decimals: Some(6),
    }
}

#[test]
fn old_readings_thin_to_the_last_of_each_day_and_newer_ones_stay() {
    let dir = tempfile::tempdir().unwrap();
    let s = IndexerStore::open(&dir.path().join("p.db")).unwrap();
    const DAY: i64 = 86_400;
    // Day 0: three readings; day 1: two (one at the same second twice);
    // day 5: two newer than the cutoff.
    for (ts, nav) in [
        (10, "a"),
        (500, "b"),
        (DAY - 1, "c"),
        (DAY + 5, "d"),
        (DAY + 9, "e"),
        (DAY + 9, "f"),
        (5 * DAY, "g"),
        (5 * DAY + 1, "h"),
    ] {
        s.insert_snapshot(&row("m", ts, nav)).unwrap();
    }
    s.insert_snapshot(&row("other", 10, "x")).unwrap();
    s.insert_snapshot(&row("other", 20, "y")).unwrap();
    assert_eq!(s.oldest_snapshot_ts("m").unwrap(), Some(10));
    let removed = s.thin_snapshots("m", 4 * DAY, DAY).unwrap();
    assert_eq!(removed, 4);
    let kept: Vec<String> = s
        .snapshots_between("m", 0, i64::MAX)
        .unwrap()
        .into_iter()
        .map(|r| r.nav)
        .collect();
    // Latest time, then latest row, per day; newer than the cutoff: all.
    assert_eq!(kept, ["c", "f", "g", "h"]);
    // Another Safe's readings are untouched.
    assert_eq!(s.snapshots_between("other", 0, i64::MAX).unwrap().len(), 2);
    assert_eq!(s.oldest_snapshot_ts("m").unwrap(), Some(DAY - 1));
    assert_eq!(s.thin_snapshots("m", 4 * DAY, 0).unwrap(), 0);
}

#[test]
fn retention_is_30_days_by_default_and_can_be_turned_off() {
    use crate::settings::{Settings, SnapshotRetention};
    let s: Settings = toml::from_str("").unwrap();
    assert_eq!(s.mcp.snapshot_retention_days, SnapshotRetention::Days(30));
    assert_eq!(
        crate::settings::McpSection::default().snapshot_retention_days,
        SnapshotRetention::Days(30)
    );
    let s: Settings = toml::from_str("[mcp]\nsnapshot_retention_days = \"off\"\n").unwrap();
    assert_eq!(s.mcp.snapshot_retention_days, SnapshotRetention::Off);
    assert_eq!(s.mcp.snapshot_retention_days.days(), None);
    let s: Settings = toml::from_str("[mcp]\nsnapshot_retention_days = 90\n").unwrap();
    assert_eq!(s.mcp.snapshot_retention_days.days(), Some(90));
    assert!(toml::from_str::<Settings>("[mcp]\nsnapshot_retention_days = \"soon\"\n").is_err());
    // It writes back the way it reads.
    for r in [SnapshotRetention::Days(30), SnapshotRetention::Off] {
        assert_eq!(SnapshotRetention::parse(&r.to_string()), Some(r));
    }
}

#[test]
fn a_choice_made_in_chat_wins_over_config_until_cleared() {
    use crate::indexer::integrity::{RETENTION_FLAG, effective_retention};
    use crate::settings::SnapshotRetention;
    let dir = tempfile::tempdir().unwrap();
    let s = IndexerStore::open(&dir.path().join("p.db")).unwrap();
    let config = SnapshotRetention::default();
    assert_eq!(effective_retention(&s, config), SnapshotRetention::Days(30));
    s.set_flag(RETENTION_FLAG, "off").unwrap();
    assert_eq!(effective_retention(&s, config), SnapshotRetention::Off);
    s.set_flag(RETENTION_FLAG, "7").unwrap();
    assert_eq!(effective_retention(&s, config), SnapshotRetention::Days(7));
    s.clear_flag(RETENTION_FLAG).unwrap();
    assert_eq!(
        effective_retention(&s, SnapshotRetention::Off),
        SnapshotRetention::Off
    );
}

#[test]
fn thinning_runs_once_a_day() {
    use crate::indexer::integrity::thin_due;
    assert!(thin_due(None, 1_000));
    assert!(!thin_due(Some(1_000), 1_000 + 86_399));
    assert!(thin_due(Some(1_000), 1_000 + 86_400));
}

/// Readings every 6 hours for 40 days, for two Safes.
fn forty_days(s: &IndexerStore) {
    const DAY: i64 = 86_400;
    for m in ["m", "other"] {
        for i in 0..(40 * 4) {
            s.insert_snapshot(&row(m, i * DAY / 4, &format!("{i}")))
                .unwrap();
        }
    }
}

/// What the poller runs, with the retention in force.
fn thin_as_the_poller(
    s: &IndexerStore,
    config: crate::settings::SnapshotRetention,
    now: i64,
) -> usize {
    use crate::indexer::integrity::*;
    match retention_cutoff(effective_retention(s, config).days(), now) {
        Some(cutoff) => s.thin_snapshots("m", cutoff, THIN_BUCKET_S).unwrap(),
        None => 0,
    }
}

#[test]
fn by_default_readings_older_than_30_days_thin_to_one_a_day() {
    const DAY: i64 = 86_400;
    let dir = tempfile::tempdir().unwrap();
    let s = IndexerStore::open(&dir.path().join("p.db")).unwrap();
    forty_days(&s);
    let now = 40 * DAY;
    let removed = thin_as_the_poller(&s, crate::settings::SnapshotRetention::default(), now);
    // Days 0..9 (before now - 30 days) keep 1 of 4 readings each.
    assert_eq!(removed, 10 * 3);
    let kept = s.snapshots_between("m", 0, i64::MAX).unwrap();
    let old: Vec<i64> = kept
        .iter()
        .filter(|r| r.ts_unix < 10 * DAY)
        .map(|r| r.ts_unix)
        .collect();
    // The last reading of each UTC day.
    assert_eq!(
        old,
        (0..10).map(|d| d * DAY + 3 * DAY / 4).collect::<Vec<_>>()
    );
    // The recent 30 days keep every reading.
    assert_eq!(
        kept.iter().filter(|r| r.ts_unix >= 10 * DAY).count(),
        30 * 4
    );
    // Another Safe is thinned on its own turn, not this one.
    assert_eq!(
        s.snapshots_between("other", 0, i64::MAX).unwrap().len(),
        160
    );
    // The history tool's daily view over the thinned span is unchanged.
    let daily = crate::tools::bucket_last_for_tests(kept.clone(), DAY);
    assert_eq!(daily.len(), 40);
}

#[test]
fn with_thinning_off_nothing_changes() {
    let dir = tempfile::tempdir().unwrap();
    let s = IndexerStore::open(&dir.path().join("p.db")).unwrap();
    forty_days(&s);
    let before = s.snapshots_between("m", 0, i64::MAX).unwrap().len();
    // Off in config.toml…
    assert_eq!(
        thin_as_the_poller(&s, crate::settings::SnapshotRetention::Off, 400 * 86_400),
        0
    );
    // …or off from chat, over the default.
    s.set_flag(crate::indexer::integrity::RETENTION_FLAG, "off")
        .unwrap();
    assert_eq!(
        thin_as_the_poller(
            &s,
            crate::settings::SnapshotRetention::default(),
            400 * 86_400
        ),
        0
    );
    assert_eq!(s.snapshots_between("m", 0, i64::MAX).unwrap().len(), before);
}

#[test]
fn the_last_reading_before_a_time_gives_its_block() {
    let dir = tempfile::tempdir().unwrap();
    let s = IndexerStore::open(&dir.path().join("p.db")).unwrap();
    assert_eq!(s.snapshot_block_at_or_before("m", 100).unwrap(), None);
    s.insert_snapshot(&row("m", 10, "a")).unwrap();
    s.insert_snapshot(&row("m", 50, "b")).unwrap();
    assert_eq!(s.snapshot_block_at_or_before("m", 49).unwrap(), Some(10));
    assert_eq!(s.snapshot_block_at_or_before("m", 50).unwrap(), Some(50));
    assert_eq!(s.snapshot_block_at_or_before("m", 9).unwrap(), None);
}

#[test]
fn the_first_reading_after_a_time_gives_its_block() {
    let dir = tempfile::tempdir().unwrap();
    let s = IndexerStore::open(&dir.path().join("p.db")).unwrap();
    assert_eq!(s.snapshot_block_at_or_after("m", 0).unwrap(), None);
    s.insert_snapshot(&row("m", 10, "a")).unwrap();
    s.insert_snapshot(&row("m", 50, "b")).unwrap();
    assert_eq!(s.snapshot_block_at_or_after("m", 10).unwrap(), Some(10));
    assert_eq!(s.snapshot_block_at_or_after("m", 11).unwrap(), Some(50));
    assert_eq!(s.snapshot_block_at_or_after("m", 51).unwrap(), None);
}

#[test]
fn the_upgrade_check_runs_once_per_build_and_keeps_its_result() {
    use crate::indexer::integrity::*;
    let dir = tempfile::tempdir().unwrap();
    let s = IndexerStore::open(&dir.path().join("p.db")).unwrap();
    assert_eq!(check_on_upgrade(&s), None);
    assert_eq!(
        s.get_flag(CHECKED_BUILD_FLAG).unwrap().as_deref(),
        Some(crate::BUILD_IDENTITY)
    );
    assert_eq!(last_damage(&s), None);
    // A recorded damage is what health_check says until the next check.
    s.set_flag(
        RESULT_FLAG,
        "Orbit's position database is damaged (the snapshots table).",
    )
    .unwrap();
    assert!(last_damage(&s).unwrap().contains("snapshots"));
    // Same build: not checked again.
    assert_eq!(check_on_upgrade(&s), None);
    assert!(last_damage(&s).is_some());
}

#[test]
fn the_retention_cutoff_is_none_until_a_period_is_set() {
    use crate::indexer::integrity::retention_cutoff;
    assert_eq!(retention_cutoff(None, 1_000_000), None);
    assert_eq!(
        retention_cutoff(Some(1), 1_000_000),
        Some(1_000_000 - 86_400)
    );
    assert_eq!(retention_cutoff(Some(u64::MAX), 1_000_000), None);
}

#[test]
fn history_says_where_kept_history_starts_and_where_it_thins() {
    use crate::tools::history_notes_for_tests as notes;
    const DAY: i64 = 86_400;
    let oldest = 20_000 * DAY;
    assert_eq!(
        notes(oldest - DAY, Some(oldest), None),
        [
            "Orbit's kept history for this Safe starts on 4 October 2024; there are no readings before it."
        ]
    );
    assert!(notes(oldest + DAY, Some(oldest), None).is_empty());
    assert_eq!(
        notes(0, None, None),
        ["Orbit has no kept readings for this Safe yet."]
    );
    let n = notes(oldest + DAY, Some(oldest), Some(oldest + 10 * DAY));
    assert_eq!(
        n,
        ["Before 14 October 2024, Orbit keeps one reading a day."]
    );
}

#[test]
fn doctor_health_and_the_poller_use_them() {
    const MAIN: &str = include_str!("../main.rs");
    assert!(MAIN.contains("orbit_mcp::indexer::integrity::check_path(db)"));
    assert!(MAIN.contains("orbit_mcp::indexer::repair::compact(&db"));
    assert!(MAIN.contains("orbit_mcp::indexer::integrity::space_words("));
    const SETUP: &str = include_str!("../tools/setup_tools.rs");
    assert!(SETUP.contains("crate::indexer::integrity::space_words("));
    assert!(SETUP.contains("crate::indexer::integrity::current_damage("));
    const POLLER: &str = include_str!("../portfolio/poller.rs");
    assert!(POLLER.contains("crate::indexer::integrity::check_on_upgrade("));
    assert!(POLLER.contains(".thin_snapshots_step("));
    assert!(POLLER.contains("tokio::task::spawn_blocking(move ||"));
    assert!(POLLER.contains("crate::indexer::integrity::thin_due("));
    assert!(POLLER.contains("crate::indexer::integrity::effective_retention("));
    const READ: &str = include_str!("../tools/read_tools.rs");
    assert!(READ.contains("\"history_note\": history_note,"));
    assert!(READ.contains("\"history_starts_unix\": kept_from,"));
    assert!(READ.contains("\"history_starts_at\": kept_from"));
    assert!(READ.contains("\"one_reading_a_day_before_unix\": one_a_day_before,"));
    assert!(MAIN.contains("orbit_mcp::indexer::repair::repair(&db"));
}

#[test]
fn the_retention_answer_says_what_it_keeps_including_zero_days() {
    use crate::indexer::integrity::retention_note;
    use crate::settings::SnapshotRetention::*;
    assert!(retention_note(Days(0)).contains("only one portfolio reading a day"));
    assert!(retention_note(Days(0)).contains("even for today"));
    assert_eq!(
        retention_note(Days(30)),
        "Orbit keeps every portfolio reading for 30 days; older readings are kept one a day."
    );
    assert!(retention_note(Days(1)).contains("for 1 day;"));
    assert_eq!(retention_note(Off), "Orbit keeps every portfolio reading.");
}

#[test]
fn thinning_in_batches_ends_where_one_pass_does() {
    const DAY: i64 = 86_400;
    let dir = tempfile::tempdir().unwrap();
    let a = IndexerStore::open(&dir.path().join("a.db")).unwrap();
    let b = IndexerStore::open(&dir.path().join("b.db")).unwrap();
    forty_days(&a);
    forty_days(&b);
    let cutoff = 30 * DAY;
    // Step by step (7 readings read per step, linear), ending
    // exactly where the whole pass does.
    let mut cursor = crate::indexer::store::ThinCursor::default();
    let mut steps = 0;
    while !cursor.done {
        a.thin_snapshots_step("m", cutoff, DAY, 7, &mut cursor)
            .unwrap();
        steps += 1;
    }
    assert!(steps > 1);
    b.thin_snapshots("m", cutoff, DAY).unwrap();
    let nav = |s: &IndexerStore| -> Vec<String> {
        s.snapshots_between("m", 0, i64::MAX)
            .unwrap()
            .into_iter()
            .map(|r| r.nav)
            .collect()
    };
    assert_eq!(nav(&a), nav(&b));
    // A second pass has nothing left to do.
    let mut again = crate::indexer::store::ThinCursor::default();
    let mut removed = 0;
    while !again.done {
        removed += a
            .thin_snapshots_step("m", cutoff, DAY, 7, &mut again)
            .unwrap();
    }
    assert_eq!(removed, 0);
    const { assert!(crate::indexer::store::THIN_BATCH_ROWS > 0) };
}

#[test]
fn unused_space_is_said_only_when_there_is_some() {
    use crate::indexer::integrity::{space_facts, space_words};
    assert_eq!(space_words(5_000_000, 0), None);
    // Raised only when unused space exceeds the space in use.
    assert_eq!(space_words(10_000_000, 5_000_000), None);
    assert_eq!(space_words(10_000_000, 4_000_000), None);
    assert!(space_words(10_000_000, 5_000_001).is_some());
    // Doctor always states the facts.
    assert_eq!(
        space_facts(5_000_000, 0),
        "Orbit's history file is 5.0 MB with no unused space."
    );
    assert_eq!(
        space_facts(10_000_000, 4_000_000),
        "Orbit's history file is 10 MB with 4.0 MB of unused space."
    );
    let w = space_words(1_220_000_000, 900_000_000).unwrap();
    assert_eq!(
        w,
        "Orbit's history file is 1220 MB and has 900 MB of unused space; stop Orbit and run \
         `orbit-mcp repair-database --compact` to reclaim it."
    );
    assert!(
        space_words(8_192, 4_097)
            .unwrap()
            .contains("less than 0.1 MB of unused")
    );
    // A thinned store has free pages to report.
    let dir = tempfile::tempdir().unwrap();
    let s = IndexerStore::open(&dir.path().join("p.db")).unwrap();
    for i in 0..300 {
        let mut r = row("m", i * 3_600, "x");
        r.positions_json = "[]".repeat(500);
        s.insert_snapshot(&r).unwrap();
    }
    s.thin_snapshots("m", 300 * 3_600, 86_400).unwrap();
    let (size, free) = s.file_space().unwrap();
    assert!(size > 0 && free > 0, "{size} {free}");
}
