//! A "without Orbit's signer" choice stops Orbit's key only when Hyperliquid first listed that key
//! at or after the choice was first saved. A key that was already registered and working keeps
//! working (the status and the save reply name the removal). Anything Orbit can't place before the
//! decline stops, as before. The times come only from Orbit's own records.

use super::listed_since_decline;
use crate::owner::hyperliquid_signer as route;
use alloy::primitives::{Address, B256};

const DECLINED_AT: u64 = 10_000_000;

fn key() -> Address {
    Address::repeat_byte(0x0b)
}

fn seen(first_seen_ms: u64) -> route::Seen {
    let mut s = route::Seen::default();
    s.agents.insert(
        key(),
        route::SeenAgent {
            name: "orbit".into(),
            first_seen_ms,
            last_seen_ms: first_seen_ms.max(DECLINED_AT) + 60_000,
            valid_until_ms: None,
        },
    );
    s
}

/// The incident: the key was registered and seen working before the choice was saved.
#[test]
fn a_key_seen_before_the_decline_is_not_stopped() {
    assert!(!listed_since_decline(
        &seen(DECLINED_AT - 7_000_000),
        &[key()],
        Some(DECLINED_AT)
    ));
    assert!(!listed_since_decline(
        &seen(DECLINED_AT - 1),
        &[key()],
        Some(DECLINED_AT)
    ));
}

#[test]
fn a_key_first_seen_at_or_after_the_decline_is_stopped() {
    assert!(listed_since_decline(
        &seen(DECLINED_AT),
        &[key()],
        Some(DECLINED_AT)
    ));
    assert!(listed_since_decline(
        &seen(DECLINED_AT + 1),
        &[key()],
        Some(DECLINED_AT)
    ));
    // Any one of Orbit's listed wallets that is new is enough.
    let other = Address::repeat_byte(0x0c);
    assert!(listed_since_decline(
        &seen(DECLINED_AT - 5),
        &[key(), other],
        Some(DECLINED_AT)
    ));
}

/// Fail closed: no first-seen record, an unreadable one, a zero time, or a decline without a time.
#[test]
fn what_orbit_cannot_place_before_the_decline_is_stopped() {
    assert!(listed_since_decline(
        &route::Seen::default(),
        &[key()],
        Some(DECLINED_AT)
    ));
    assert!(listed_since_decline(&seen(0), &[key()], Some(DECLINED_AT)));
    assert!(listed_since_decline(&seen(DECLINED_AT - 5), &[key()], None));
    // An unreadable record reads as empty, so it stops.
    let dir = tempfile::tempdir().unwrap();
    let path = route::seen_path(dir.path(), "hyperevm-safe");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"{not json").unwrap();
    let read = route::load_seen(dir.path(), "hyperevm-safe");
    assert!(listed_since_decline(&read, &[key()], Some(DECLINED_AT)));
}

fn save(
    state: &std::path::Path,
    safe: Address,
    without_signer: bool,
) -> crate::perp_markets::Draft {
    let s = crate::perp_markets::Snapshot {
        digest: "d".into(),
        candidates: Vec::new(),
    };
    crate::perp_markets::save_at_root(
        state,
        safe,
        "hash".into(),
        &[],
        &s,
        B256::ZERO,
        without_signer,
    )
    .unwrap()
}

/// Saving the decline again never moves its line past a key that appeared in between; choosing the
/// signer again and declining afresh starts a new line.
#[test]
fn a_decline_saved_again_keeps_when_it_was_first_saved() {
    let dir = tempfile::tempdir().unwrap();
    let safe = Address::repeat_byte(0x11);
    let first = save(dir.path(), safe, true);
    let first_at = first.first_declined_at_ms.unwrap();
    assert_eq!(first.declined_at_ms, Some(first_at));
    std::thread::sleep(std::time::Duration::from_millis(5));
    let again = save(dir.path(), safe, true);
    assert_eq!(again.first_declined_at_ms, Some(first_at));
    assert!(again.declined_at_ms.unwrap() > first_at);
    let with = save(dir.path(), safe, false);
    assert_eq!(with.first_declined_at_ms, None);
    std::thread::sleep(std::time::Duration::from_millis(5));
    let fresh = save(dir.path(), safe, true);
    assert!(fresh.first_declined_at_ms.unwrap() > first_at);
}

/// A decline the agent saves never lifts a stop that is already engaged.
#[test]
fn saving_a_decline_leaves_an_engaged_stop_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let safe = Address::repeat_byte(0x12);
    let stop = crate::hl_agent::LocalStop::for_safe(dir.path(), safe);
    stop.engage().unwrap();
    save(dir.path(), safe, true);
    save(dir.path(), safe, false);
    assert!(stop.engaged());
}
