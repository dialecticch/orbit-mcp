use std::collections::BTreeMap;

use alloy::primitives::{Address, B256};

use super::*;
use crate::owner::module_settings::State;

fn snapshot(machine: &str, chain: &str, safe: Address) -> Snapshot {
    Snapshot {
        machine: machine.into(),
        chain: chain.into(),
        chain_id: 8453,
        safe,
        module: Address::repeat_byte(4),
        block: 7,
        inventory_complete: true,
        inventory_note: String::new(),
        state: State {
            controls: None,
            module_code_hash: B256::ZERO,
            owners: vec![safe],
            threshold: "1".into(),
            root: B256::repeat_byte(9),
            mode: 2,
            accounting_currency: Address::ZERO,
            feeds: BTreeMap::new(),
            feed_thresholds_seconds: BTreeMap::new(),
            swappers: BTreeMap::new(),
        },
    }
}

#[test]
fn saved_read_comes_back_for_the_same_wallet() {
    let dir = tempfile::tempdir().unwrap();
    let safe = Address::repeat_byte(1);
    let s = snapshot("base-safe", "base", safe);
    save(dir.path(), &s, 1_000).unwrap();
    let (back, at) = load_for(dir.path(), "base-safe", "base", safe, 1_060).unwrap();
    assert_eq!(at, 1_000);
    assert_eq!(back.block, 7);
    assert_eq!(back.state, s.state);
}

#[test]
fn another_wallet_network_or_name_gets_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let safe = Address::repeat_byte(1);
    save(dir.path(), &snapshot("base-safe", "base", safe), 1_000).unwrap();
    assert!(
        load_for(
            dir.path(),
            "base-safe",
            "base",
            Address::repeat_byte(2),
            1_000
        )
        .is_none()
    );
    assert!(load_for(dir.path(), "base-safe", "ethereum", safe, 1_000).is_none());
    assert!(load_for(dir.path(), "other", "base", safe, 1_000).is_none());
}

#[test]
fn old_or_future_reads_are_not_used() {
    let dir = tempfile::tempdir().unwrap();
    let safe = Address::repeat_byte(1);
    save(dir.path(), &snapshot("base-safe", "base", safe), 1_000).unwrap();
    assert!(load_for(dir.path(), "base-safe", "base", safe, 1_000 + MAX_AGE_SECS).is_some());
    assert!(load_for(dir.path(), "base-safe", "base", safe, 1_001 + MAX_AGE_SECS).is_none());
    assert!(load_for(dir.path(), "base-safe", "base", safe, 999).is_none());
}

#[test]
fn each_wallet_keeps_its_own_read_and_bad_files_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (Address::repeat_byte(1), Address::repeat_byte(2));
    save(dir.path(), &snapshot("one", "base", a), 1_000).unwrap();
    save(dir.path(), &snapshot("two", "base", b), 2_000).unwrap();
    assert_eq!(
        load_for(dir.path(), "one", "base", a, 2_000).unwrap().1,
        1_000
    );
    assert_eq!(
        load_for(dir.path(), "two", "base", b, 2_000).unwrap().1,
        2_000
    );
    std::fs::write(
        dir.path().join("owner").join("module-last.json"),
        b"not json",
    )
    .unwrap();
    assert!(load_for(dir.path(), "one", "base", a, 2_000).is_none());
    save(dir.path(), &snapshot("one", "base", a), 3_000).unwrap();
    assert_eq!(
        load_for(dir.path(), "one", "base", a, 3_000).unwrap().1,
        3_000
    );
}

#[test]
fn read_field_variants() {
    let fresh = read(true, Some(5));
    assert_eq!(fresh["status"], "fresh");
    assert_eq!(fresh["observed_at"], 5);
    assert!(fresh["reason"].is_null());
    let stale = read(false, Some(5));
    assert_eq!(stale["status"], "stale");
    assert_eq!(stale["observed_at"], 5);
    assert_eq!(stale["reason"], UNREAD);
    let unread = read(false, None);
    assert_eq!(unread["status"], "unread");
    assert!(unread["observed_at"].is_null());
    assert_eq!(unread["reason"], UNREAD);
}
