//! Every staleness and history sentence the owner page can show is in plain
//! words: no block number, no tool name, no step for the agent. A saved reading
//! past its refresh window carries one freshness sentence that nothing beside it contradicts.
use super::history_stale::{
    catch_up_health_detail, health_entry, is_portfolio_warning, portfolio_warning,
    portfolio_warning_for,
};
use super::*;
use crate::indexer::sync_stuck::{self, StuckRange};

const NOW: i64 = 1_793_016_000;
const SAVED: i64 = NOW - 3 * 3600;

fn stuck() -> StuckRange {
    StuckRange {
        from: 49_475_130,
        to: 49_475_139,
        reason: "error code -32602: invalid block range".into(),
        since_unix: NOW - 3 * 3600,
        last_unix: NOW,
        read_up_to_unix: Some(NOW - 26 * 3600),
        endpoints: 1,
    }
}

/// What the owner may not read: agent steps, tool names, and the words of
/// the defects this file exists for.
fn agent_text(text: &str) -> Vec<String> {
    let tools: Vec<String> = [
        "health_check",
        "get_portfolio",
        "record_rpc_profile",
        "get_onboarding_status",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let mut found = crate::onboard::owner_words::jargon(text, &tools);
    let lower = text.to_lowercase();
    for phrase in [
        "block",
        "fresh read",
        "fresh=true",
        "run the",
        "technical",
        "poll interval",
        "checkpoint",
        "sync",
    ] {
        if lower.contains(phrase) {
            found.push(phrase.to_string());
        }
    }
    found
}

/// Every sentence, from every builder, as the owner page would show it (the
/// page leaves out lines behind the technical prefix).
fn owner_sentences() -> Vec<String> {
    let sync = crate::Error::Rpc(format!("{INVENTORY_SYNC_FAILED}: get_logs failed"));
    let late = crate::Error::Config("the live read took longer than 540s".into());
    let other = crate::Error::Rpc("Portfolio chain identity unavailable".into());
    let store = crate::Error::Internal(eyre::eyre!("{INVENTORY_SYNC_FAILED}: locked"));
    let caught = Some((49_558_234, 49_596_677));
    let mut out = vec![
        stale_snapshot_warnings(3 * 3600, 60)[0].clone(),
        saved_balances_warning(SAVED),
        saved_balances_from(SAVED),
        past_activity_unreadable_warning(SAVED),
        catch_up_words(49_558_234, 49_596_677),
        portfolio_warning(&stuck(), NOW),
        portfolio_warning_for(&stuck(), NOW, false),
        health_entry("hyperevm-safe", "hyperevm", &stuck(), &[], NOW)["owner_note"]
            .as_str()
            .unwrap()
            .to_string(),
    ];
    for (error, progress) in [
        (&late, caught),
        (&sync, caught),
        (&sync, None),
        (&other, None),
        (&store, caught),
    ] {
        if let FreshReadFailure::Warn(w, note) =
            fresh_read_failure("hyperevm-safe", error, progress, Some(SAVED))
        {
            out.push(w);
            if let Some(n) = note {
                assert!(
                    n.starts_with(TECHNICAL_NOTE),
                    "the agent's note is hidden: {n}"
                );
            }
        }
    }
    out.retain(|w| !w.starts_with(TECHNICAL_NOTE));
    out
}

#[test]
fn every_staleness_and_history_sentence_is_in_owner_words() {
    let all = owner_sentences();
    assert!(all.len() >= 12, "{all:#?}");
    for w in &all {
        assert!(agent_text(w).is_empty(), "{:?} in {w}", agent_text(w));
    }
}

/// The agent keeps what the owner no longer reads: how far the catch-up got.
#[test]
fn the_agent_keeps_the_block_progress_behind_the_technical_prefix() {
    let late = crate::Error::Config("the live read took longer than 540s".into());
    let FreshReadFailure::Warn(_, Some(note)) = fresh_read_failure(
        "hyperevm-safe",
        &late,
        Some((49_558_234, 49_596_677)),
        Some(SAVED),
    ) else {
        panic!("a note for the agent");
    };
    assert!(note.starts_with(TECHNICAL_NOTE), "{note}");
    assert!(note.contains("49,558,234 of 49,596,677"), "{note}");
}

fn row(ts: i64, warnings: &[String]) -> crate::indexer::SnapshotRow {
    crate::indexer::SnapshotRow {
        machine: "demo".into(),
        block: 100,
        ts_unix: ts,
        nav: "20.00".into(),
        nav_currency: ORACLE_REFERENCE_CURRENCY.into(),
        positions_json: "[]".into(),
        balances_json: "[]".into(),
        guardrails_json: serde_json::to_string(&Guardrails {
            operating_mode: "OPEN".into(),
            paused: false,
            suspended: false,
            max_swap_loss_bps: 30,
            max_pos_increase_loss_bps: 50,
            max_pos_decrease_loss_bps: 50,
            instr_cooldown_s: Some(0),
            root: "0xabc".into(),
            root_matches_local_rootfile: RootMatch::Known(true),
        })
        .unwrap(),
        warnings_json: serde_json::to_string(warnings).unwrap(),
        nav_decimals: Some(18),
    }
}

fn owner_lines(doc: &PortfolioDoc) -> Vec<&String> {
    doc.warnings
        .iter()
        .filter(|w| !w.starts_with(TECHNICAL_NOTE))
        .collect()
}

fn freshness_lines<'a>(lines: &[&'a String]) -> Vec<&'a String> {
    lines
        .iter()
        .copied()
        .filter(|w| {
            w.contains("last updated") || w.contains("saved balances") || w.contains("up to date")
        })
        .collect()
}

/// A reading 3 hours old saved while the history was stuck, a record that has
/// since moved past the gap, and a fresh read that ran out of time catching up:
/// one freshness sentence, no "up to date", no block number.
#[test]
fn an_old_reading_has_one_freshness_sentence_and_no_contradiction() {
    let dir = tempfile::tempdir().unwrap();
    let store = Mutex::new(IndexerStore::open(&dir.path().join("positions.db")).unwrap());
    let saved_with = vec![portfolio_warning(&stuck(), SAVED)];
    let FreshReadFailure::Warn(w, note) = fresh_read_failure(
        "demo",
        &crate::Error::Config("the live read took longer than 540s".into()),
        Some((49_558_234, 49_596_677)),
        Some(SAVED),
    ) else {
        panic!()
    };
    let extra: Vec<String> = std::iter::once(w).chain(note).collect();
    // The record has moved past the gap: no stuck record stands.
    let doc = doc_from_snapshot(
        &row(SAVED, &saved_with),
        "hyperevm",
        NOW,
        60,
        &extra,
        &store,
    );
    let lines = owner_lines(&doc);
    let fresh = freshness_lines(&lines);
    assert_eq!(
        fresh,
        [&"Your balances were last updated 3 hours ago.".to_string()],
        "{lines:#?}"
    );
    assert!(!lines.iter().any(|w| is_portfolio_warning(w)), "{lines:#?}");
    assert!(
        lines
            .iter()
            .any(|w| w.starts_with("Orbit is still catching up")),
        "{lines:#?}"
    );
    for w in &lines {
        assert!(agent_text(w).is_empty(), "{:?} in {w}", agent_text(w));
    }
    // The agent still has the figures.
    assert!(
        doc.warnings
            .iter()
            .any(|w| w.starts_with(TECHNICAL_NOTE) && w.contains("49,558,234")),
        "{:#?}",
        doc.warnings
    );
}

/// Still stuck: said again from the record as it stands, and without
/// "up to date" once the reading itself is old.
#[test]
fn a_stuck_record_is_said_from_now_and_never_claims_old_balances_are_current() {
    let dir = tempfile::tempdir().unwrap();
    let store = Mutex::new(IndexerStore::open(&dir.path().join("positions.db")).unwrap());
    {
        let g = store.lock().unwrap();
        g.set_checkpoint("demo", stuck().from - 1).unwrap();
        sync_stuck::record(&g, "demo", stuck()).unwrap();
    }
    let saved_with = vec![portfolio_warning(&stuck(), SAVED)];
    // Old: one freshness sentence, the history sentence without the claim.
    let old = doc_from_snapshot(&row(SAVED, &saved_with), "hyperevm", NOW, 60, &[], &store);
    let lines = owner_lines(&old);
    assert_eq!(freshness_lines(&lines).len(), 1, "{lines:#?}");
    let history: Vec<_> = lines.iter().filter(|w| is_portfolio_warning(w)).collect();
    assert_eq!(history.len(), 1, "{lines:#?}");
    assert!(!history[0].contains("up to date"), "{}", history[0]);
    assert!(history[0].contains("about 26 hours ago"), "{}", history[0]);
    // Within the refresh window: the live wording, said once.
    let recent = doc_from_snapshot(
        &row(NOW - 30, &saved_with),
        "hyperevm",
        NOW,
        60,
        &[],
        &store,
    );
    let lines = owner_lines(&recent);
    let history: Vec<_> = lines.iter().filter(|w| is_portfolio_warning(w)).collect();
    assert_eq!(history.len(), 1, "{lines:#?}");
    assert!(history[0].starts_with("Balances and positions are up to date."));
}

/// Readable and catching up is said, with how far, and never blocks.
#[test]
fn catching_up_says_how_far_in_plain_words_and_does_not_block() {
    let d = catch_up_health_detail(49_558_234, 49_596_677);
    assert_eq!(d["blocking"], false);
    assert_eq!(d["blocks_behind"], 38_443);
    let note = d["note"].as_str().unwrap();
    assert!(note.contains("still catching up"), "{note}");
    assert!(note.contains("about 38,443 blocks to go"), "{note}");
    assert!(note.contains("isn't blocking anything"), "{note}");
    // A catch-up can be stalled while the balances are old, so the note
    // claims nothing about them.
    assert!(!note.contains("update"), "{note}");
}

/// A failure of Orbit's own store never sends the owner to the network connection.
#[test]
fn a_store_failure_does_not_blame_the_connection() {
    let store = crate::Error::Internal(eyre::eyre!("{INVENTORY_SYNC_FAILED}: locked"));
    let words = refresh_failure_words(&store);
    assert_eq!(words, "its balances couldn't be read");
    for saved in [Some(SAVED), None] {
        let said = match fresh_read_failure("base-safe", &store, None, saved) {
            FreshReadFailure::Warn(w, _) | FreshReadFailure::Fail(w) => w,
        };
        assert!(!said.contains("network"), "{said}");
    }
}
