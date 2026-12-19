//! The stop given with a perp order, placed after the fill, against the fake exchange.
use super::*;
use crate::tools::perp_stops::{
    EntryStatus, Intent, ReviewNext, Step, StopAsk, StopPreview, check_at_preview, checked_preview,
    confirm, end_without_stop, forget_pending, intents, not_placed, not_placed_sentence, pass_one,
    percent_bps, review_next, save_pending, settle, step_json, stop_cloid, stop_cloid_gen,
    trigger_from_percent,
};
use alloy::primitives::B256;

const ENTRY_CLOID: &str = "0x00000000000000434c4f494400000090";

fn preview_of(stop: StopAsk, created: u64) -> StopPreview {
    let (stop_price, stop_percent_bps) = match stop {
        StopAsk::Price(p) => (Some(p.as_str().to_owned()), None),
        StopAsk::Percent(b) => (None, Some(b)),
    };
    StopPreview {
        safe: safe(),
        chain_id: 999,
        coin: "HYPE".into(),
        asset: 159,
        sz_decimals: 2,
        entry_is_buy: true,
        entry_cloid: ENTRY_CLOID.into(),
        entry_tif: "ioc".into(),
        entry_call_hash: B256::repeat_byte(1),
        stop_price,
        stop_percent_bps,
        whole_position: false,
        created_at_ms: created,
    }
}

fn price(p: &str) -> StopAsk {
    StopAsk::Price(WireDecimal::parse(p).unwrap())
}

fn intent_for(p: &StopPreview) -> Intent {
    Intent {
        intent_id: format!("{}-abc", p.created_at_ms),
        confirm_hash: p.confirm_hash(),
        preview_id: p.preview_id(),
        entry_cloid: p.entry_cloid.clone(),
        safe: p.safe,
        created_at_ms: p.created_at_ms,
        state: "waiting".into(),
        reason: None,
        generation: 0,
        stop_oid: None,
        review_id: None,
        sent_at_ms: None,
        arrive_by_ms: None,
    }
}

fn entry(status: &str, sz: &str, orig: &str, at: u64) -> EntryStatus {
    crate::tools::perp_stops::parse_entry_status(&json!({
        "status": "order",
        "order": {"order": {"coin": "HYPE", "side": "B", "sz": sz, "origSz": orig,
                            "timestamp": at, "cloid": ENTRY_CLOID},
                  "status": status, "statusTimestamp": at}
    }))
    .unwrap()
    .unwrap()
}

/// A long HYPE position of `size` at an average entry of 40, mark `mark`, entry `status`.
fn venue_with(size: &str, mark: &str, status: EntryStatus) -> Fake {
    let v = Fake::long(size, mark);
    *v.entry.lock().unwrap() = vec![Ok(Some(status))];
    v
}

async fn run(
    venue: &Fake,
    gates: &(dyn Fn() -> Result<(), Refusal> + Send + Sync),
    p: &StopPreview,
) -> Step {
    let auth = authority(declared(Some(500)), gates);
    let (_d, nonces) = nonces();
    pass_one(venue, &auth, &intent_for(p), Some(p), &key(), &nonces).await
}

fn only_orders(venue: &Fake) -> Vec<Value> {
    venue
        .submitted()
        .iter()
        .map(|b| {
            assert_eq!(b["action"]["type"], "order", "never a cancel: {b}");
            b["action"].clone()
        })
        .collect()
}

#[tokio::test]
async fn a_filled_market_entry_gets_one_reduce_only_stop_with_its_own_client_id() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let step = run(&venue, &open_gates, &p).await;
    assert!(
        matches!(step, Step::Placed { crossed: false, .. }),
        "{step:?}"
    );
    let sent = only_orders(&venue);
    assert_eq!(sent.len(), 1);
    let order = &sent[0]["orders"][0];
    assert_eq!(order["r"], true);
    assert_eq!(order["b"], false, "a long's stop sells");
    assert_eq!(order["s"], "2.5", "the size is the position read now");
    assert_eq!(order["t"]["trigger"]["tpsl"], "sl");
    assert_eq!(order["t"]["trigger"]["triggerPx"], "38");
    assert_eq!(
        order["c"],
        crate::hl_exchange::cloid_text(stop_cloid(&intent_for(&p).intent_id))
    );
    assert_eq!(sent[0]["grouping"], "positionTpsl");
}

#[tokio::test]
async fn a_partial_fill_gets_its_stop_whether_the_rest_was_cancelled_or_still_rests() {
    let p = preview_of(price("38"), NOW - 1_000);
    for status in [
        entry("canceled", "1.5", "2.5", NOW - 500),
        entry("open", "1.5", "2.5", NOW - 500),
    ] {
        let venue = venue_with("1", "45", status);
        let step = run(&venue, &open_gates, &p).await;
        assert!(matches!(step, Step::Placed { .. }), "{step:?}");
        assert_eq!(only_orders(&venue)[0]["orders"][0]["s"], "1");
    }
    // Nothing filled: an open entry waits, a cancelled one is dropped.
    let venue = venue_with("1", "45", entry("open", "2.5", "2.5", NOW - 500));
    assert_eq!(
        run(&venue, &open_gates, &p).await,
        Step::Waiting("entry_open")
    );
    let venue = venue_with("1", "45", entry("canceled", "2.5", "2.5", NOW - 500));
    assert_eq!(run(&venue, &open_gates, &p).await, Step::Dropped);
    assert!(venue.submitted().is_empty());
}

#[tokio::test]
async fn a_position_that_already_existed_is_covered_whole() {
    let mut p = preview_of(price("38"), NOW - 1_000);
    p.whole_position = true;
    // 2.5 held before, 1 bought now.
    let venue = venue_with("3.5", "45", entry("filled", "0.0", "1", NOW - 500));
    assert!(matches!(
        run(&venue, &open_gates, &p).await,
        Step::Placed { .. }
    ));
    assert_eq!(only_orders(&venue)[0]["orders"][0]["s"], "3.5");
}

#[tokio::test]
async fn a_trigger_the_price_already_passed_is_still_placed() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "37", entry("filled", "0.0", "2.5", NOW - 500));
    let step = run(&venue, &open_gates, &p).await;
    assert!(
        matches!(step, Step::Placed { crossed: true, .. }),
        "{step:?}"
    );
}

#[tokio::test]
async fn an_existing_looser_stop_stays_and_the_new_one_is_added() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    venue.book.lock().unwrap().push(resting_stop(7)); // at 35
    assert!(matches!(
        run(&venue, &open_gates, &p).await,
        Step::Placed { .. }
    ));
    let book = venue.book.lock().unwrap().clone();
    assert!(
        book.iter().any(|r| r.oid == 7),
        "the older stop is untouched"
    );
    assert_eq!(book.len(), 2);
    assert_eq!(only_orders(&venue).len(), 1);
}

#[tokio::test]
async fn a_stop_on_the_profit_side_at_placing_is_refused() {
    // The average entry moved below the stop (an earlier position at a lower price).
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    *venue.entry_px.lock().unwrap() = "37".into();
    assert_eq!(
        run(&venue, &open_gates, &p).await,
        Step::Refused("profit_side")
    );
    assert!(venue.submitted().is_empty());
}

#[tokio::test]
async fn a_percentage_is_taken_from_the_average_entry() {
    let p = preview_of(StopAsk::Percent(500), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    assert!(matches!(
        run(&venue, &open_gates, &p).await,
        Step::Placed { .. }
    ));
    assert_eq!(
        only_orders(&venue)[0]["orders"][0]["t"]["trigger"]["triggerPx"],
        "38"
    );
}

#[tokio::test]
async fn the_stop_switch_holds_it_and_nothing_is_sent() {
    let stopped = || {
        Err(Refusal {
            state: "stopped",
            sentence: "stopped".into(),
            next: None,
        })
    };
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    assert_eq!(run(&venue, &stopped, &p).await, Step::Waiting("stopped"));
    assert!(venue.submitted().is_empty());
}

#[tokio::test]
async fn a_gtc_entry_that_fills_after_a_day_still_gets_its_stop() {
    let day = 24 * 3_600_000;
    let p = preview_of(price("38"), NOW - 2 * day);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - day / 2));
    assert!(matches!(
        run(&venue, &open_gates, &p).await,
        Step::Placed { .. }
    ));
    // Still open after two days: it keeps waiting, never expires on its own.
    let venue = venue_with("2.5", "45", entry("open", "2.5", "2.5", NOW - 2 * day + 10));
    assert_eq!(
        run(&venue, &open_gates, &p).await,
        Step::Waiting("entry_open")
    );
}

#[tokio::test]
async fn an_entry_that_never_arrived_or_an_older_order_in_the_slot_is_not_this_entry() {
    // Unknown shortly after the intent: wait. Unknown well after it: it never arrived.
    let fresh = preview_of(price("38"), NOW - 1_000);
    let venue = Fake::long("2.5", "45");
    assert_eq!(
        run(&venue, &open_gates, &fresh).await,
        Step::Waiting("entry_not_seen_yet")
    );
    let old = preview_of(price("38"), NOW - 10 * 60_000);
    assert_eq!(run(&venue, &open_gates, &old).await, Step::Dropped);
    // An order with the same slot id from before the intent: not this entry.
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 5_000));
    assert_eq!(
        run(&venue, &open_gates, &fresh).await,
        Step::Waiting("entry_not_seen_yet")
    );
    assert!(venue.submitted().is_empty());
}

#[tokio::test]
async fn a_closed_or_turned_position_gets_nothing() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    *venue.positions.lock().unwrap() = vec![Ok(None)];
    assert_eq!(
        run(&venue, &open_gates, &p).await,
        Step::Stale("no_position")
    );
    *venue.positions.lock().unwrap() = vec![Ok(Some("-1".into()))];
    assert_eq!(
        run(&venue, &open_gates, &p).await,
        Step::Stale("position_turned")
    );
    assert!(venue.submitted().is_empty());
}

#[tokio::test]
async fn an_entry_on_another_market_or_side_is_refused() {
    let p = preview_of(price("38"), NOW - 1_000);
    let mut other = entry("filled", "0.0", "2.5", NOW - 500);
    other.is_buy = false;
    let venue = venue_with("2.5", "45", other);
    assert_eq!(
        run(&venue, &open_gates, &p).await,
        Step::Refused("entry_mismatch")
    );
}

/// Sent, then the process died before the book was read back: the next pass finds the stop by its
/// client id and sends nothing again. A second pass after that sends nothing either.
#[tokio::test]
async fn a_crash_after_the_send_and_a_double_pass_never_place_twice() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    venue
        .book_unreadable_after_submit
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(run(&venue, &open_gates, &p).await, Step::Unconfirmed);
    venue
        .book_unreadable_after_submit
        .store(false, std::sync::atomic::Ordering::SeqCst);
    for _ in 0..2 {
        assert!(matches!(
            run(&venue, &open_gates, &p).await,
            Step::Placed { .. }
        ));
    }
    assert_eq!(only_orders(&venue).len(), 1);
}

#[tokio::test]
async fn a_preview_that_doesnt_match_places_nothing() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let auth = authority(declared(None), &open_gates);
    let (_d, n) = nonces();
    assert_eq!(
        pass_one(&venue, &auth, &intent_for(&p), None, &key(), &n).await,
        Step::Refused("preview_mismatch")
    );
    assert!(venue.submitted().is_empty());
}

/// The records: the intent holds references only, and a changed preview or intent is caught by
/// the hash before anything is read from it.
#[test]
fn a_tampered_record_is_never_used() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let call = json!({"kind": "manage_position", "mgmt_action": "x", "mgmt_params": {"slot": "0"}});
    let mut p = preview_of(price("38"), NOW - 1_000);
    p.entry_call_hash = crate::tools::perp_stops::call_hash(&call);
    save_pending(state, &call, &p).unwrap();
    // Another call finds nothing; this one writes the intent and moves the preview.
    let other = json!({"kind": "manage_position", "mgmt_action": "y"});
    assert!(confirm(state, safe(), &other, NOW).unwrap().is_none());
    let intent = confirm(state, safe(), &call, NOW).unwrap().unwrap();
    assert!(
        confirm(state, safe(), &call, NOW).unwrap().is_none(),
        "used once"
    );
    let on_disk: Value = serde_json::from_slice(
        &std::fs::read(
            state
                .join("perp-stops")
                .join(format!("{:x}", safe()))
                .join("intents")
                .join(format!("{}.json", intent.intent_id)),
        )
        .unwrap(),
    )
    .unwrap();
    let mut keys: Vec<&str> = on_disk
        .as_object()
        .unwrap()
        .keys()
        .map(|k| k.as_str())
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "confirm_hash",
            "created_at_ms",
            "entry_cloid",
            "intent_id",
            "preview_id",
            "reason",
            "safe",
            "state"
        ]
    );
    assert_eq!(checked_preview(state, &intent), Some(p.clone()));
    // The stop price changed in the confirmed preview: refused.
    let confirmed = state
        .join("perp-stops")
        .join(format!("{:x}", safe()))
        .join("confirmed")
        .join(format!("{}.json", intent.preview_id));
    let text = std::fs::read_to_string(&confirmed).unwrap();
    std::fs::write(&confirmed, text.replace("\"38\"", "\"30\"")).unwrap();
    assert_eq!(checked_preview(state, &intent), None);
    std::fs::write(&confirmed, &text).unwrap();
    // The intent's hash changed: refused.
    let mut forged = intent.clone();
    forged.confirm_hash = B256::repeat_byte(9);
    assert_eq!(checked_preview(state, &forged), None);
    // An unreadable intent file is listed as refused, never skipped.
    let bad = confirmed
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("intents")
        .join("junk.json");
    std::fs::write(&bad, "{").unwrap();
    let listed = intents(state, safe());
    assert!(
        listed
            .iter()
            .any(|i| i.intent_id == "junk" && i.state == "refused")
    );
    // A preview of the same call without a stop takes the pending one away.
    save_pending(state, &call, &p).unwrap();
    forget_pending(state, safe(), &call);
    assert!(confirm(state, safe(), &call, NOW).unwrap().is_none());
}

#[test]
fn the_preview_checks_the_stop_before_anything_is_recorded() {
    let px = |p: &str| WireDecimal::parse(p).unwrap();
    // A buy's stop below the order's price; on the profit side it is refused.
    assert_eq!(
        check_at_preview(&price("38"), true, false, &px("40"), 2, None, "HYPE"),
        Ok(false)
    );
    assert_eq!(
        check_at_preview(&price("41"), true, false, &px("40"), 2, None, "HYPE")
            .unwrap_err()
            .state,
        "stop_on_profit_side"
    );
    assert_eq!(
        check_at_preview(&price("39"), false, false, &px("40"), 2, None, "HYPE")
            .unwrap_err()
            .state,
        "stop_on_profit_side"
    );
    // Off the price grid: refused, never rounded.
    assert_eq!(
        check_at_preview(&price("38.1234"), true, false, &px("40"), 2, None, "HYPE")
            .unwrap_err()
            .state,
        "bad_stop_price"
    );
    // A reduce-only order takes no stop.
    assert_eq!(
        check_at_preview(&price("38"), true, true, &px("40"), 2, None, "HYPE")
            .unwrap_err()
            .state,
        "stop_with_reduce"
    );
    // A position on the same side: the stop covers all of it. The other way: refused.
    assert_eq!(
        check_at_preview(&price("38"), true, false, &px("40"), 2, Some("1"), "HYPE"),
        Ok(true)
    );
    assert_eq!(
        check_at_preview(&price("38"), true, false, &px("40"), 2, Some("-1"), "HYPE")
            .unwrap_err()
            .state,
        "stop_other_side"
    );
    assert_eq!(percent_bps("5"), Some(500));
    assert_eq!(percent_bps("2.5"), Some(250));
    assert_eq!(percent_bps("0.25%"), Some(25));
    for bad in ["0", "100", "-1", "1.234", "", "abc"] {
        assert_eq!(percent_bps(bad), None, "{bad}");
    }
    // A percentage rounds onto the grid toward the entry.
    assert_eq!(
        trigger_from_percent(&px("43.21"), 333, true, 2)
            .unwrap()
            .as_str(),
        "41.772"
    );
    assert_eq!(
        trigger_from_percent(&px("43.21"), 333, false, 2)
            .unwrap()
            .as_str(),
        "44.648"
    );
}

#[test]
fn a_record_that_cannot_be_written_is_reported_not_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let intent = intent_for(&preview_of(price("38"), NOW - 1_000));
    // Written normally, the refusal lands on the record.
    assert!(settle(state, &intent, &Step::Refused("profit_side")));
    let saved = intents(state, safe());
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].state, "refused");

    // A folder that cannot hold records: every write that matters says so.
    let blocked = tempfile::tempdir().unwrap();
    let stops = blocked
        .path()
        .join("perp-stops")
        .join(format!("{:x}", safe()));
    std::fs::create_dir_all(&stops).unwrap();
    std::fs::write(stops.join("intents"), b"not a folder").unwrap();
    let b = blocked.path();
    assert!(!settle(b, &intent, &Step::Refused("profit_side")));
    assert!(!settle(b, &intent, &Step::Stale("entry_gone")));
    assert!(!settle(b, &intent, &Step::Unconfirmed));
    assert!(!settle(b, &intent, &Step::Waiting("entry_resting")));
    // Nothing to write: an unchanged wait and a closed stop are fine.
    let mut same = intent.clone();
    same.reason = Some("entry_resting".into());
    assert!(settle(b, &same, &Step::Waiting("entry_resting")));
    assert!(settle(b, &intent, &Step::Dropped));
}

/// The same pass, for an intent already guarding a stop.
async fn run_guarding(venue: &Fake, p: &StopPreview, oid: u64, generation: u32) -> Step {
    let mut i = intent_for(p);
    i.state = "guarding".into();
    i.stop_oid = Some(oid);
    i.generation = generation;
    let auth = authority(declared(Some(500)), &open_gates);
    let (_d, nonces) = nonces();
    pass_one(venue, &auth, &i, Some(p), &key(), &nonces).await
}

async fn placed_first(venue: &Fake, p: &StopPreview) -> u64 {
    match run(venue, &open_gates, p).await {
        Step::Placed {
            oid, generation: 0, ..
        } => oid,
        other => panic!("{other:?}"),
    }
}

/// After a resize: one new order at `size` under the next client id, the old stop cancelled,
/// and only the new stop left on the book.
fn assert_resized(venue: &Fake, p: &StopPreview, old: u64, step: &Step, size: &str) {
    let new = match step {
        Step::Placed {
            oid, generation: 1, ..
        } => *oid,
        other => panic!("{other:?}"),
    };
    assert_ne!(new, old);
    let sent = venue.submitted();
    assert_eq!(sent.len(), 3, "first stop, resized stop, cancel: {sent:?}");
    let order = &sent[1]["action"]["orders"][0];
    assert_eq!(order["s"], size, "the stop follows the position");
    assert_eq!(order["r"], true);
    assert_eq!(order["t"]["trigger"]["triggerPx"], "38");
    assert_eq!(
        order["c"],
        crate::hl_exchange::cloid_text(stop_cloid_gen(&intent_for(p).intent_id, 1))
    );
    assert_eq!(sent[2]["action"]["type"], "cancel");
    assert_eq!(sent[2]["action"]["cancels"][0]["o"], old);
    let book = venue.book.lock().unwrap();
    assert_eq!(book.len(), 1, "{book:?}");
    assert_eq!(book[0].oid, new);
    assert_eq!(book[0].size, size);
}

#[tokio::test]
async fn a_fill_after_the_stop_grows_the_stop_to_the_position() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let old = placed_first(&venue, &p).await;
    *venue.positions.lock().unwrap() = vec![Ok(Some("4".into()))];
    let step = run_guarding(&venue, &p, old, 0).await;
    assert_resized(&venue, &p, old, &step, "4");
}

#[tokio::test]
async fn a_position_that_shrinks_shrinks_its_stop() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let old = placed_first(&venue, &p).await;
    *venue.positions.lock().unwrap() = vec![Ok(Some("1".into()))];
    let step = run_guarding(&venue, &p, old, 0).await;
    assert_resized(&venue, &p, old, &step, "1");
}

#[tokio::test]
async fn a_closed_position_closes_the_record_and_leaves_the_stop_to_the_exchange() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let old = placed_first(&venue, &p).await;
    *venue.positions.lock().unwrap() = vec![Ok(None)];
    let step = run_guarding(&venue, &p, old, 0).await;
    assert!(matches!(step, Step::Stale("no_position")), "{step:?}");
    assert_eq!(venue.submitted().len(), 1, "nothing sent on close");

    let dir = tempfile::tempdir().unwrap();
    let waiting = intent_for(&p);
    assert!(settle(
        dir.path(),
        &waiting,
        &Step::Placed {
            oid: old,
            crossed: false,
            generation: 0
        }
    ));
    let stored = intents(dir.path(), safe());
    assert_eq!(stored.len(), 1);
    let guarding = stored[0].clone();
    assert_eq!(guarding.state, "guarding");
    assert_eq!(guarding.stop_oid, Some(old));
    assert!(settle(dir.path(), &guarding, &step));
    assert!(intents(dir.path(), safe()).is_empty(), "the record closes");
}

#[tokio::test]
async fn an_unchanged_position_sends_nothing() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let old = placed_first(&venue, &p).await;
    let step = run_guarding(&venue, &p, old, 0).await;
    assert!(
        matches!(step, Step::Placed { oid, generation: 0, .. } if oid == old),
        "{step:?}"
    );
    assert_eq!(venue.submitted().len(), 1);
}

#[tokio::test]
async fn a_crash_mid_resize_finishes_by_cancelling_the_old_stop() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let old = placed_first(&venue, &p).await;
    *venue.positions.lock().unwrap() = vec![Ok(Some("4".into()))];
    let new = match run_guarding(&venue, &p, old, 0).await {
        Step::Placed {
            oid, generation: 1, ..
        } => oid,
        other => panic!("{other:?}"),
    };
    // The record was not saved: the old stop comes back on the book, as if never cancelled.
    let mut r = venue.book.lock().unwrap()[0].clone();
    r.oid = old;
    r.cloid = Some(crate::hl_exchange::cloid_text(stop_cloid_gen(
        &intent_for(&p).intent_id,
        0,
    )));
    venue.book.lock().unwrap().insert(0, r);
    let step = run_guarding(&venue, &p, old, 0).await;
    assert!(
        matches!(step, Step::Placed { oid, generation: 1, .. } if oid == new),
        "{step:?}"
    );
    let book = venue.book.lock().unwrap();
    assert_eq!(book.len(), 1, "{book:?}");
    assert_eq!(book[0].oid, new);
}

#[tokio::test]
async fn an_old_stop_whose_cancel_failed_is_swept_after_the_record_moves_on() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let old = placed_first(&venue, &p).await;
    *venue.positions.lock().unwrap() = vec![Ok(Some("4".into()))];
    let new = match run_guarding(&venue, &p, old, 0).await {
        Step::Placed {
            oid, generation: 1, ..
        } => oid,
        other => panic!("{other:?}"),
    };
    // The cancel didn't land, and the record was saved at the new generation.
    let mut r = venue.book.lock().unwrap()[0].clone();
    r.oid = old;
    r.cloid = Some(crate::hl_exchange::cloid_text(stop_cloid_gen(
        &intent_for(&p).intent_id,
        0,
    )));
    venue.book.lock().unwrap().insert(0, r);
    *venue.positions.lock().unwrap() = vec![Ok(Some("4".into()))];
    let step = run_guarding(&venue, &p, new, 1).await;
    assert!(
        matches!(step, Step::Placed { oid, generation: 1, .. } if oid == new),
        "{step:?}"
    );
    let sent = venue.submitted();
    assert_eq!(
        sent.len(),
        4,
        "first stop, resized stop, cancel, sweep: {sent:?}"
    );
    assert_eq!(sent[3]["action"]["type"], "cancel");
    assert_eq!(sent[3]["action"]["cancels"][0]["o"], old);
    let book = venue.book.lock().unwrap();
    assert_eq!(book.len(), 1, "{book:?}");
    assert_eq!(book[0].oid, new);
}

async fn run_intent(venue: &Fake, p: &StopPreview, i: &Intent) -> Step {
    let auth = authority(declared(Some(500)), &open_gates);
    let (_d, nonces) = nonces();
    pass_one(venue, &auth, i, Some(p), &key(), &nonces).await
}

#[test]
fn a_review_is_read_for_the_stop_by_its_own_status() {
    let now = 1_000_000;
    let exp = now + 60;
    assert_eq!(review_next(Some("pending"), exp, now), ReviewNext::Waiting);
    assert_eq!(
        review_next(Some("pending"), now - 1, now),
        ReviewNext::Ended("review_expired")
    );
    // Claimed or broadcast is not sent yet: the clock waits (Security F1).
    for not_yet in ["executing", "broadcast_pending"] {
        assert_eq!(
            review_next(Some(not_yet), exp, now),
            ReviewNext::Waiting,
            "{not_yet}"
        );
    }
    assert_eq!(review_next(Some("executed"), exp, now), ReviewNext::Sent);
    assert_eq!(
        review_next(Some("unresolved"), exp, now),
        ReviewNext::SentUnknown
    );
    for (s, why) in [
        ("objected", "review_rejected"),
        ("rejected", "review_rejected"),
        ("expired", "review_expired"),
        ("failed", "review_not_sent"),
        ("dropped", "review_not_sent"),
    ] {
        assert_eq!(
            review_next(Some(s), exp, now),
            ReviewNext::Ended(why),
            "{s}"
        );
    }
    assert_eq!(
        review_next(None, exp, now),
        ReviewNext::Ended("review_missing")
    );
}

#[test]
fn a_review_that_never_settles_ends_at_the_backstop_with_a_notice() {
    // Security F2: an unknown status, or one stuck sending, waits, then ends; never without end.
    let exp = 1_000_000;
    for s in ["something_new", "executing", "broadcast_pending"] {
        assert_eq!(
            review_next(Some(s), exp, exp + 60),
            ReviewNext::Waiting,
            "{s}"
        );
        assert_eq!(
            review_next(
                Some(s),
                exp,
                exp + crate::tools::perp_stops::REVIEW_BACKSTOP_S + 1
            ),
            ReviewNext::Ended("review_unknown"),
            "{s}"
        );
    }
    let p = preview_of(price("38"), NOW);
    let i = intent_for(&p);
    assert_eq!(
        crate::tools::perp_stops::review_unreadable(&i, NOW + 60_000),
        ReviewNext::Waiting
    );
    assert_eq!(
        crate::tools::perp_stops::review_unreadable(
            &i,
            NOW + crate::tools::perp_stops::REVIEW_UNREADABLE_MAX_MS + 1
        ),
        ReviewNext::Ended("review_unknown")
    );
    assert!(
        not_placed_sentence("HYPE", "review_unknown")
            .contains("couldn't tell whether its review sent the order")
    );
}

#[tokio::test]
async fn a_review_still_sending_after_a_minute_then_executed_gets_its_stop() {
    // Claimed ten minutes after the intent, sending for over a minute, then executed: the clock
    // starts at "executed", so the fill a moment later gets its stop.
    let p = preview_of(price("38"), NOW - 10 * 60_000);
    let claimed = 1_000_000;
    assert_eq!(
        review_next(Some("executing"), claimed + 600, claimed + 90),
        ReviewNext::Waiting
    );
    assert_eq!(
        review_next(Some("executed"), claimed + 600, claimed + 120),
        ReviewNext::Sent
    );
    let mut i = intent_for(&p);
    i.sent_at_ms = Some(NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    assert!(matches!(
        run_intent(&venue, &p, &i).await,
        Step::Placed { .. }
    ));
}

#[tokio::test]
async fn an_unsettled_review_send_may_still_arrive_until_its_own_bound() {
    // Intent an hour old; the review couldn't settle the send: counted from now, not the intent.
    let p = preview_of(price("38"), NOW - 60 * 60_000);
    let mut i = intent_for(&p);
    i.arrive_by_ms = Some(NOW + 4 * 60_000);
    let venue = Fake::long("2.5", "45");
    assert_eq!(
        run_intent(&venue, &p, &i).await,
        Step::Waiting("entry_not_seen_yet")
    );
    i.arrive_by_ms = Some(NOW - 1);
    assert_eq!(run_intent(&venue, &p, &i).await, Step::Dropped);
}

#[tokio::test]
async fn an_entry_approved_after_a_long_review_gets_its_stop_from_the_moment_it_was_sent() {
    // Intent written ten minutes ago; the review sent the entry a moment ago, and it filled.
    let p = preview_of(price("38"), NOW - 10 * 60_000);
    let mut i = intent_for(&p);
    i.sent_at_ms = Some(NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    assert!(matches!(
        run_intent(&venue, &p, &i).await,
        Step::Placed { .. }
    ));
    // Not seen yet, shortly after the send: it waits.
    let venue = Fake::long("2.5", "45");
    assert_eq!(
        run_intent(&venue, &p, &i).await,
        Step::Waiting("entry_not_seen_yet")
    );
}

#[tokio::test]
async fn a_send_slower_than_a_minute_still_gets_its_stop_when_it_arrives() {
    // A stalled send has no send moment: the wider bound applies, not the minute.
    let p = preview_of(price("38"), NOW - 3 * 60_000);
    let i = intent_for(&p);
    let venue = Fake::long("2.5", "45");
    assert_eq!(
        run_intent(&venue, &p, &i).await,
        Step::Waiting("entry_not_seen_yet")
    );
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    assert!(matches!(
        run_intent(&venue, &p, &i).await,
        Step::Placed { .. }
    ));
    // A known send more than a minute ago that Hyperliquid never saw: it never arrived.
    let mut sent = intent_for(&p);
    sent.sent_at_ms = Some(NOW - 2 * 60_000);
    let venue = Fake::long("2.5", "45");
    assert_eq!(run_intent(&venue, &p, &sent).await, Step::Dropped);
}

#[test]
fn a_stop_that_ends_without_being_placed_is_recorded_and_said() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let p = preview_of(price("38"), NOW - 10 * 60_000);
    let intent = intent_for(&p);
    crate::tools::perp_stops::save_intent(state, &intent).unwrap();
    for (why, words) in [
        (
            "review_rejected",
            "because the order wasn't approved and was never sent.",
        ),
        (
            "entry_not_filled",
            "If a position came from it, that position has no stop-loss from this order.",
        ),
    ] {
        let mut i = intent.clone();
        i.intent_id = format!("{}-{why}", intent.intent_id);
        crate::tools::perp_stops::save_intent(state, &i).unwrap();
        let rec = end_without_stop(state, &i, "HYPE", why, NOW).unwrap();
        assert_eq!(rec.reason, why);
        assert!(not_placed_sentence("HYPE", why).ends_with(words), "{why}");
        assert!(
            not_placed_sentence("HYPE", why)
                .starts_with("Orbit didn't place the stop-loss for your HYPE order, because")
        );
        assert!(
            intents(state, safe())
                .iter()
                .all(|x| x.intent_id != i.intent_id),
            "closed"
        );
    }
    assert_eq!(not_placed(state, safe()).len(), 2);
}

#[test]
fn an_order_held_for_review_tells_the_agent_what_happens_to_its_stop() {
    let v = step_json(Some(&Step::Waiting("in_review")), "id-1");
    assert_eq!(v["state"], "in_review");
    assert!(
        v["sentence"]
            .as_str()
            .unwrap()
            .contains("Orbit keeps its stop-loss and places it after the order is sent and fills")
    );
}

// ── the Service's own wiring: execute's answer, the review store, the pass, the records ─────────
// These drive `Service::stop_after_entry` and `Service::pass_intents` against a real offline
// Service (its indexer's pending-confirmations store, its state folder, its operation rows) and
// the scripted exchange. The prologue of `perp_stop_pass_for` (protective_local,
// protective_declared, the gate) is not driven here: the authority is the test's own.

mod service {
    use super::*;
    use crate::tools::perp_stops::IN_REVIEW_SENTENCE;

    const REVIEW: &str = "review-1";

    /// A Service, and the intent execute's confirm wrote for a stop given with a HYPE entry.
    async fn service_with_intent(
        dir: &std::path::Path,
        p: &StopPreview,
    ) -> (crate::tools::Service, Intent) {
        let svc = crate::tools::tests::offline_service(dir).await;
        let state = svc.settings().state_dir();
        let call = json!({"entry": p.entry_cloid});
        // The preview names the exact call it was made for.
        let mut p = p.clone();
        p.entry_call_hash = crate::tools::perp_stops::call_hash(&call);
        crate::tools::perp_stops::save_pending(&state, &call, &p).unwrap();
        let intent = crate::tools::perp_stops::confirm(&state, p.safe, &call, p.created_at_ms)
            .unwrap()
            .expect("the confirm writes the intent");
        (svc, intent)
    }

    /// The review the policy opened for the entry, as the store holds it.
    fn review(svc: &crate::tools::Service, mode: &str, status: &str) {
        let now = chrono::Utc::now().timestamp();
        let store = svc.inner.indexer.lock().unwrap();
        if store.get_pending(REVIEW).unwrap().is_none() {
            store
                .insert_pending(&crate::indexer::PendingConfirmation {
                    id: REVIEW.into(),
                    machine: "demo".into(),
                    call_spec_json: "{}".into(),
                    summary_json: "{}".into(),
                    sim_json: "{}".into(),
                    reason: "notional exceeds the review threshold".into(),
                    initiator: "agent".into(),
                    created_unix: now,
                    expires_unix: now + 7_200,
                    status: "pending".into(),
                    result_json: None,
                    mode: mode.into(),
                    resolve_after: (mode == "veto_window").then_some(now + 3_600),
                    target: "mainnet".into(),
                })
                .unwrap();
        }
        store.set_pending_status(REVIEW, status, None).unwrap();
    }

    /// Execute's answer for an entry the policy held: the stop waits in review.
    async fn held(svc: &crate::tools::Service, intent: &Intent) {
        let state = svc.settings().state_dir();
        let answer = svc
            .stop_after_entry(
                "demo",
                &state,
                intent,
                &json!({"status": "pending_confirmation", "pending_id": REVIEW}),
            )
            .await;
        assert_eq!(answer["state"], "in_review", "{answer}");
        assert_eq!(answer["sentence"], IN_REVIEW_SENTENCE);
        let saved = intents(&state, safe());
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].state, "in_review");
        assert_eq!(saved[0].review_id.as_deref(), Some(REVIEW));
    }

    /// One pass of the Service over the Safe's intents.
    async fn pass(svc: &crate::tools::Service, venue: &Fake) -> Vec<(Intent, Step)> {
        let auth = authority(declared(Some(500)), &open_gates);
        let (_d, nonces) = nonces();
        svc.pass_intents(
            "demo",
            "hyperevm",
            safe(),
            &auth,
            venue,
            &key(),
            &nonces,
            None,
            (
                std::time::Instant::now(),
                std::time::Duration::from_millis(1),
            ),
        )
        .await
    }

    fn filled() -> Fake {
        venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW + 1_000))
    }

    fn operation(
        svc: &crate::tools::Service,
        intent: &Intent,
    ) -> crate::indexer::store::OperationRow {
        svc.inner
            .indexer
            .lock()
            .unwrap()
            .get_operation(&format!("hl-perp-stop-{}", intent.intent_id))
            .unwrap()
            .expect("an operation row for the stop")
    }

    #[tokio::test]
    async fn a_review_held_then_approved_late_gets_its_stop() {
        let dir = tempfile::tempdir().unwrap();
        let p = preview_of(price("38"), NOW);
        let (svc, intent) = service_with_intent(dir.path(), &p).await;
        held(&svc, &intent).await;
        review(&svc, "veto_window", "pending");

        // Waiting for the owner, long past the arrival clock: nothing sent, nothing dropped.
        let venue = filled();
        let steps = pass(&svc, &venue).await;
        assert!(
            matches!(steps.as_slice(), [(_, Step::Waiting("in_review"))]),
            "{steps:?}"
        );
        assert!(venue.submitted().is_empty());
        assert_eq!(
            intents(&svc.settings().state_dir(), safe())[0].state,
            "in_review"
        );

        // The review sends it; the entry fills: one reduce-only stop.
        review(&svc, "veto_window", "executed");
        let steps = pass(&svc, &venue).await;
        assert!(
            matches!(steps.as_slice(), [(_, Step::Placed { .. })]),
            "{steps:?}"
        );
        let sent = only_orders(&venue);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["orders"][0]["t"]["trigger"]["tpsl"], "sl");
        assert_eq!(sent[0]["orders"][0]["r"], true);
        assert_eq!(
            operation(&svc, &intent).reason.as_deref(),
            Some("Stop-loss on HYPE placed after the fill")
        );
        assert!(not_placed(&svc.settings().state_dir(), safe()).is_empty());
    }

    #[tokio::test]
    async fn a_rejected_review_places_nothing_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let p = preview_of(price("38"), NOW);
        let (svc, intent) = service_with_intent(dir.path(), &p).await;
        held(&svc, &intent).await;
        review(&svc, "explicit_approval", "rejected");

        let venue = filled();
        let steps = pass(&svc, &venue).await;
        assert!(
            matches!(steps.as_slice(), [(_, Step::Dropped)]),
            "{steps:?}"
        );
        assert!(venue.submitted().is_empty(), "nothing goes to the exchange");
        let state = svc.settings().state_dir();
        assert!(intents(&state, safe()).is_empty(), "the intent is closed");
        let gone = not_placed(&state, safe());
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0].reason, "review_rejected");
        assert_eq!(gone[0].coin, "HYPE");
        let row = operation(&svc, &intent);
        assert_eq!(row.reason_code.as_deref(), Some("stop_not_placed"));
        assert_eq!(
            row.reason.as_deref(),
            Some(not_placed_sentence("HYPE", "review_rejected").as_str())
        );
    }

    #[tokio::test]
    async fn a_review_send_that_takes_longer_than_a_minute_still_gets_its_stop() {
        let dir = tempfile::tempdir().unwrap();
        // The intent is from long ago: a clock from the intent would have dropped it.
        let p = preview_of(price("38"), NOW);
        let (svc, intent) = service_with_intent(dir.path(), &p).await;
        held(&svc, &intent).await;
        review(&svc, "veto_window", "executing");

        let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW + 1_000));
        // Still sending: it waits, whatever the time since the intent.
        let steps = pass(&svc, &venue).await;
        assert!(
            matches!(steps.as_slice(), [(_, Step::Waiting("in_review"))]),
            "{steps:?}"
        );
        assert!(venue.submitted().is_empty());
        let steps = pass(&svc, &venue).await;
        assert!(
            matches!(steps.as_slice(), [(_, Step::Waiting("in_review"))]),
            "{steps:?}"
        );

        // Mined at last: the stop follows the fill.
        review(&svc, "veto_window", "executed");
        let steps = pass(&svc, &venue).await;
        assert!(
            matches!(steps.as_slice(), [(_, Step::Placed { .. })]),
            "{steps:?}"
        );
        assert_eq!(only_orders(&venue).len(), 1);
        assert!(not_placed(&svc.settings().state_dir(), safe()).is_empty());
    }

    #[tokio::test]
    async fn a_cautious_order_above_the_rail_waits_for_approval_then_gets_its_stop() {
        // Cautious (the setup default) holds this order for explicit approval: see
        // policy::engine::the_cautious_rail_holds_an_order_above_five_percent_for_explicit_approval.
        let dir = tempfile::tempdir().unwrap();
        let p = preview_of(StopAsk::Percent(500), NOW);
        let (svc, intent) = service_with_intent(dir.path(), &p).await;
        held(&svc, &intent).await;
        review(&svc, "explicit_approval", "pending");

        let venue = filled();
        let steps = pass(&svc, &venue).await;
        assert!(
            matches!(steps.as_slice(), [(_, Step::Waiting("in_review"))]),
            "{steps:?}"
        );
        assert!(venue.submitted().is_empty());

        // The owner approves by signature; the approval runs the order.
        review(&svc, "explicit_approval", "executed");
        let steps = pass(&svc, &venue).await;
        assert!(
            matches!(steps.as_slice(), [(_, Step::Placed { .. })]),
            "{steps:?}"
        );
        let sent = only_orders(&venue);
        assert_eq!(sent.len(), 1);
        // 5% under the average entry of 40.
        assert_eq!(sent[0]["orders"][0]["t"]["trigger"]["triggerPx"], "38");
    }
}
