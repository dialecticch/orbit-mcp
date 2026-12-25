use super::*;
use crate::hl_monitor::Foreign;
use std::collections::{BTreeMap, BTreeSet};

const ACCOUNT: Address = Address::repeat_byte(5);
const NOW: u64 = 1_800_000_000_000;
static NONE: BTreeSet<u64> = BTreeSet::new();

fn fill(coin: &str, side: &str, before: &str, sz: &str, oid: u64, at: u64) -> Value {
    json!({"coin": coin, "side": side, "startPosition": before, "sz": sz, "px": "100",
           "oid": oid, "tid": oid * 10, "time": at, "dir": "Close"})
}

fn foreign(oid: u64) -> Foreign {
    Foreign {
        kind: "fill".into(),
        coin: "ETH".into(),
        oid: Some(oid),
        tid: Some(oid * 10),
        side: None,
        size: None,
        price: None,
        time_ms: NOW,
    }
}

fn told(known: Vec<Closed>, fills: Value, others: &[Foreign], ours: &[u64]) -> Vec<Closed> {
    told_with(known, fills, others, ours, &NONE)
}

fn told_with(
    known: Vec<Closed>,
    fills: Value,
    others: &[Foreign],
    ours: &[u64],
    excess: &BTreeSet<u64>,
) -> Vec<Closed> {
    let protective = BTreeMap::from([(1, "sl".to_owned()), (2, "tp".to_owned())]);
    let ours: BTreeSet<u64> = ours.iter().copied().collect();
    let verdict = Verdict {
        account: ACCOUNT,
        protective: &protective,
        ours: &ours,
        excess,
        foreign: others.iter().collect(),
    };
    merge(known, &fills, &verdict, NOW)
}

/// Each way a position can go, a short as well as a long.
#[test]
fn each_way_a_position_was_closed_is_told_apart() {
    let mut liquidated = fill("SOL", "A", "3", "3", 6, NOW);
    liquidated["liquidation"] =
        json!({"liquidatedUser": format!("{ACCOUNT:?}"), "method": "market"});
    let mut other_side = fill("XRP", "A", "3", "3", 3, NOW);
    other_side["liquidation"] =
        json!({"liquidatedUser": format!("{:?}", Address::repeat_byte(9)), "method": "market"});
    let fills = json!([
        fill("ETH", "B", "-0.5", "0.5", 1, NOW),
        fill("BTC", "A", "0.01", "0.01", 2, NOW),
        fill("xyz:NVDA", "A", "2", "2", 3, NOW),
        fill("HYPE", "A", "7", "7", 4, NOW),
        fill("DOGE", "A", "7", "7", 5, NOW),
        liquidated,
        other_side,
    ]);
    let all = told(vec![], fills, &[foreign(4)], &[1, 2, 3]);
    let how = |coin: &str| all.iter().find(|c| c.coin == coin).map(|c| c.how);
    assert_eq!(how("ETH"), Some(How::StopLoss));
    assert_eq!(how("BTC"), Some(How::TakeProfit));
    assert_eq!(how("xyz:NVDA"), Some(How::OrbitOrder));
    assert_eq!(how("HYPE"), Some(How::NotThroughOrbit));
    assert_eq!(how("DOGE"), Some(How::CantTell));
    assert_eq!(how("SOL"), Some(How::Liquidated));
    assert_eq!(how("XRP"), Some(How::OrbitOrder));
}

/// A fill that leaves something, opens, turns the position round, or trades spot closes nothing.
#[test]
fn only_a_fill_that_ends_at_zero_counts() {
    let fills = json!([
        fill("ETH", "A", "2", "1", 1, NOW),
        fill("BTC", "B", "0", "1", 1, NOW),
        fill("SOL", "A", "1", "3", 1, NOW),
        fill("@107", "A", "5", "5", 1, NOW),
        fill("PURR/USDC", "A", "5", "5", 1, NOW),
        {"coin": "HYPE", "side": "A", "sz": "1", "oid": 1, "time": NOW},
    ]);
    assert!(told(vec![], fills, &[], &[1]).is_empty());
}

/// One it couldn't tell is told once its order is known; the newest closing of a market wins; old
/// ones go.
#[test]
fn a_later_verdict_and_a_newer_closing_replace_the_kept_one() {
    let first = told(
        vec![],
        json!([fill("ETH", "A", "1", "1", 8, NOW - 50)]),
        &[],
        &[],
    );
    assert_eq!(first[0].how, How::CantTell);
    let known = told(first.clone(), json!([]), &[], &[8]);
    assert_eq!(known[0].how, How::OrbitOrder);
    let newer = told(
        known,
        json!([fill("ETH", "A", "1", "1", 1, NOW)]),
        &[],
        &[1, 8],
    );
    assert_eq!((newer.len(), newer[0].how), (1, How::StopLoss));
    let old = told(
        vec![],
        json!([fill("ETH", "A", "1", "1", 1, NOW - KEPT_MS - 1)]),
        &[],
        &[1],
    );
    assert!(old.is_empty());
}

/// A row about one fill says nothing about the order's other fills; a row about the order does.
#[test]
fn one_foreign_fill_is_not_the_whole_order() {
    let mut other_fill = foreign(1);
    other_fill.tid = Some(999);
    let fills = json!([fill("ETH", "A", "1", "1", 1, NOW)]);
    let all = told(vec![], fills.clone(), &[other_fill.clone()], &[1]);
    assert_eq!(all[0].how, How::StopLoss);
    other_fill.tid = None;
    let all = told(vec![], fills, &[other_fill], &[1]);
    assert_eq!(all[0].how, How::NotThroughOrbit);
}

/// The order check takes a row back once a late send is found: the closing follows, also when its
/// fill isn't read any more. A check that can't tell changes nothing.
#[test]
fn a_verdict_taken_back_is_corrected_and_an_unsure_check_changes_nothing() {
    let first = told(
        vec![],
        json!([fill("ETH", "A", "1", "1", 8, NOW)]),
        &[foreign(8)],
        &[],
    );
    assert_eq!(first[0].how, How::NotThroughOrbit);
    let unsure = told(first.clone(), json!([]), &[], &[]);
    assert_eq!(unsure[0].how, How::NotThroughOrbit);
    let late = told(first, json!([]), &[], &[8]);
    assert_eq!(late[0].how, How::OrbitOrder);
}

/// The same fill is still listed at the next check, but its row is gone: the verdict stays, unless
/// its order is found to be Orbit's.
#[test]
fn a_fill_read_again_without_its_row_keeps_its_verdict() {
    let fills = json!([fill("ETH", "A", "1", "1", 8, NOW)]);
    let first = told(vec![], fills.clone(), &[foreign(8)], &[]);
    let again = told(first, fills.clone(), &[], &[]);
    assert_eq!((again.len(), again[0].how), (1, How::NotThroughOrbit));
    let late = told(again, fills, &[], &[8]);
    assert_eq!((late.len(), late[0].how), (1, How::OrbitOrder));
}

/// A fill beyond what Orbit's order was for never becomes Orbit's, also once its row is gone.
#[test]
fn a_fill_beyond_orbits_order_is_never_judged_again() {
    let fills = json!([fill("ETH", "A", "1", "1", 8, NOW)]);
    let beyond = BTreeSet::from([80]);
    let first = told_with(vec![], fills.clone(), &[foreign(8)], &[8], &beyond);
    assert_eq!(
        (first[0].how, first[0].excess),
        (How::NotThroughOrbit, true)
    );
    for fills in [fills, json!([])] {
        let later = told(first.clone(), fills, &[], &[8]);
        assert_eq!(later, first);
    }
}

/// It isn't Orbit's either when its row is gone at the first look, or when an earlier check took it
/// for Orbit's.
#[test]
fn a_fill_beyond_orbits_order_needs_no_row() {
    let fills = json!([fill("ETH", "A", "1", "1", 8, NOW)]);
    let beyond = BTreeSet::from([80]);
    let kept = told(vec![], fills.clone(), &[], &[8]);
    assert_eq!(kept[0].how, How::OrbitOrder);
    for known in [vec![], kept] {
        let all = told_with(known, fills.clone(), &[], &[8], &beyond);
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].how, all[0].excess), (How::NotThroughOrbit, true));
    }
}

/// Never more than the limit, the newest first.
#[test]
fn the_record_has_an_upper_limit() {
    let fills: Vec<Value> = (0..KEPT as u64 + 5)
        .map(|i| fill(&format!("C{i}"), "A", "1", "1", i, NOW - i))
        .collect();
    let all = told(vec![], json!(fills), &[], &[]);
    assert_eq!((all.len(), all[0].coin.as_str()), (KEPT, "C0"));
}

/// A damaged record is replaced at the next closing; one that can't be written, or is held by
/// another Orbit, only loses this entry. Nothing changed: nothing written.
#[test]
fn a_damaged_or_held_record_costs_only_the_record() {
    let dir = tempfile::tempdir().unwrap();
    let (protective, ours) = (BTreeMap::new(), BTreeSet::from([1]));
    let verdict = Verdict {
        account: ACCOUNT,
        protective: &protective,
        ours: &ours,
        excess: &NONE,
        foreign: vec![],
    };
    let file = path(dir.path(), ACCOUNT);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"{damaged").unwrap();
    assert!(load(dir.path(), ACCOUNT).is_empty());
    record(dir.path(), ACCOUNT, &json!([]), &verdict, NOW);
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"{damaged",
        "nothing new, nothing written"
    );
    let closed = json!([fill("ETH", "A", "1", "1", 1, NOW)]);
    let held = hold(&file).unwrap();
    record(dir.path(), ACCOUNT, &closed, &verdict, NOW);
    assert!(load(dir.path(), ACCOUNT).is_empty());
    drop(held);
    record(dir.path(), ACCOUNT, &closed, &verdict, NOW);
    assert_eq!(load(dir.path(), ACCOUNT)[0].how, How::OrbitOrder);
}

/// Saved and read back; an earlier closing says nothing about a position seen later.
#[test]
fn the_record_is_read_back_and_matched_by_time() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("hyperliquid")).unwrap();
    let protective = BTreeMap::from([(1, "sl".to_owned())]);
    let verdict = Verdict {
        account: ACCOUNT,
        protective: &protective,
        ours: &BTreeSet::from([1]),
        excess: &NONE,
        foreign: vec![],
    };
    record(
        dir.path(),
        ACCOUNT,
        &json!([fill("ETH", "A", "1", "1", 1, NOW)]),
        &verdict,
        NOW,
    );
    let all = load(dir.path(), ACCOUNT);
    assert_eq!(since(&all, "ETH", NOW).unwrap().how, How::StopLoss);
    assert!(since(&all, "ETH", NOW + 1).is_none());
    assert!(since(&all, "BTC", 0).is_none());
}
