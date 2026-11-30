//! Failed attempts settle after a week or when the user clears them.

use super::*;
use crate::reliability::{disposition, is_closed};

fn store() -> IndexerStore {
    IndexerStore::open(std::path::Path::new(":memory:")).unwrap()
}

fn op(id: &str, status: &str, updated: i64) -> OperationRow {
    OperationRow {
        id: id.into(),
        machine: "base-safe".into(),
        kind: "execute".into(),
        status: status.into(),
        reason_code: Some("caps.per_tx".into()),
        reason: Some("notional exceeds the cap".into()),
        remediation: None,
        tx_hash: None,
        detail_json: "{}".into(),
        created_unix: updated,
        updated_unix: updated,
    }
}

const NOW: i64 = 1_800_000_000;
const OLD: i64 = NOW - SETTLE_AFTER_S - 60;
const RECENT: i64 = NOW - 3600;

fn incomplete(s: &IndexerStore) -> Vec<String> {
    s.operations_page(OperationQuery {
        since: 0,
        limit: 100,
        incomplete_only: true,
        ..Default::default()
    })
    .unwrap()
    .into_iter()
    .map(|r| r.id)
    .collect()
}

#[test]
fn old_failures_settle_and_recent_ones_stay_visible() {
    let s = store();
    for (id, status, at) in [
        ("old-pre", st::PRECONDITION_MISSING, OLD),
        ("old-policy", st::POLICY_DENIED, OLD),
        ("old-sim", st::SIM_FAILED, OLD),
        ("old-rpc", st::RPC_UNAVAILABLE, OLD),
        ("old-reverted", st::REVERTED, OLD),
        ("new-pre", st::PRECONDITION_MISSING, RECENT),
        // Never settled however old: they may still land, or need someone.
        ("old-pending", st::PENDING, OLD),
        ("old-manual", st::MANUAL_CHECK_REQUIRED, OLD),
        ("old-unconfirmed", st::SEND_UNCONFIRMED, OLD),
    ] {
        s.record_operation(&op(id, status, at)).unwrap();
    }
    assert_eq!(settle_stale(&s, NOW).unwrap(), 5);
    let mut left = incomplete(&s);
    left.sort();
    assert_eq!(
        left,
        ["new-pre", "old-manual", "old-pending", "old-unconfirmed"]
    );
    // A second tick has nothing left to do.
    assert_eq!(settle_stale(&s, NOW).unwrap(), 0);
}

#[test]
fn settling_keeps_the_reason_the_time_and_the_original_status() {
    let s = store();
    s.record_operation(&op("x", st::POLICY_DENIED, OLD))
        .unwrap();
    settle_stale(&s, NOW).unwrap();
    let row = s.get_operation("x").unwrap().unwrap();
    assert_eq!(row.status, st::SETTLED);
    assert_eq!(row.reason_code.as_deref(), Some("caps.per_tx"));
    assert_eq!(row.reason.as_deref(), Some("notional exceeds the cap"));
    assert_eq!(row.updated_unix, OLD, "history keeps its place in time");
    let attempts = s.attempts("x").unwrap();
    assert!(
        attempts.iter().any(|a| a.status == st::POLICY_DENIED),
        "the original classification is kept: {attempts:?}"
    );
    assert!(is_closed(st::SETTLED));
    assert_eq!(disposition(st::SETTLED), "silent");
}

#[test]
fn the_owner_clears_one_failure_at_once_and_nothing_else() {
    let s = store();
    s.record_operation(&op("fail", st::SIM_FAILED, RECENT))
        .unwrap();
    s.record_operation(&op("flight", st::PENDING, RECENT))
        .unwrap();
    s.record_operation(&op("done", st::EXECUTED, RECENT))
        .unwrap();
    assert!(settle_one(&s, "fail", NOW).unwrap());
    assert!(!settle_one(&s, "fail", NOW).unwrap(), "already settled");
    assert!(!settle_one(&s, "flight", NOW).unwrap());
    assert!(!settle_one(&s, "done", NOW).unwrap());
    assert!(!settle_one(&s, "missing", NOW).unwrap());
    assert_eq!(incomplete(&s), ["flight"]);
}

#[test]
fn a_flood_older_than_one_page_settles_over_ticks() {
    let s = store();
    for i in 0..620 {
        s.record_operation(&op(&format!("f{i:04}"), st::PRECONDITION_MISSING, OLD - i))
            .unwrap();
    }
    let first = settle_stale(&s, NOW).unwrap();
    assert_eq!(first, 500);
    assert_eq!(settle_stale(&s, NOW).unwrap(), 120);
    assert!(incomplete(&s).is_empty());
}
