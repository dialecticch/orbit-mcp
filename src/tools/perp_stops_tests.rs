//! The stop given with a perp order, placed after the fill, against the fake exchange.
use super::*;
use crate::tools::perp_stops::{
    CROSSED_RECHECK, EntryStatus, Intent, NO_POSITION_RECHECK_MS, POSITION_NOT_SEEN, ReviewNext,
    Step, StopAsk, StopPreview, call_hash, check_at_preview, checked_preview, confirm,
    end_without_stop, forget_pending, intents, not_placed, not_placed_sentence, pass_one,
    percent_bps, review_next, review_stop_line, save_pending, settle, step_json, stop_cloid,
    stop_cloid_gen, stop_for_call, trigger_from_percent,
};
use crate::tools::perp_stops::{CrossedAt, average_after_add, crossed_after_add, crossed_refusal};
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
        no_position_seen_ms: None,
        crossed_seen_ms: None,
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
    let mut seen = intent_for(&p);
    seen.no_position_seen_ms = Some(NOW - NO_POSITION_RECHECK_MS);
    assert_eq!(
        run_intent(&venue, &p, &seen).await,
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
    assert!(settle(state, &intent, &Step::Refused("profit_side"), NOW));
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
    assert!(!settle(b, &intent, &Step::Refused("profit_side"), NOW));
    assert!(!settle(b, &intent, &Step::Stale("entry_gone"), NOW));
    assert!(!settle(b, &intent, &Step::Unconfirmed, NOW));
    assert!(!settle(b, &intent, &Step::Waiting("entry_resting"), NOW));
    // Nothing to write: an unchanged wait and a closed stop are fine.
    let mut same = intent.clone();
    same.reason = Some("entry_resting".into());
    assert!(settle(b, &same, &Step::Waiting("entry_resting"), NOW));
    assert!(settle(b, &intent, &Step::Dropped, NOW));
}

/// The same pass, for an intent already guarding a stop.
async fn run_guarding(venue: &Fake, p: &StopPreview, oid: u64, generation: u32) -> Step {
    run_guarding_seen(venue, p, oid, generation, None).await
}

async fn run_guarding_seen(
    venue: &Fake,
    p: &StopPreview,
    oid: u64,
    generation: u32,
    seen: Option<u64>,
) -> Step {
    let mut i = intent_for(p);
    i.no_position_seen_ms = seen;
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
    let step = run_guarding_seen(&venue, &p, old, 0, Some(NOW - NO_POSITION_RECHECK_MS)).await;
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
        },
        NOW
    ));
    let stored = intents(dir.path(), safe());
    assert_eq!(stored.len(), 1);
    let guarding = stored[0].clone();
    assert_eq!(guarding.state, "guarding");
    assert_eq!(guarding.stop_oid, Some(old));
    assert!(settle(dir.path(), &guarding, &step, NOW));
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

/// A position read that lags the fill: one "no position" read never ends the stop. The stop waits,
/// and is placed as soon as a read finds the position; only a second read at least
/// NO_POSITION_RECHECK_MS later that still finds none ends it as not placed.
#[tokio::test]
async fn one_lagging_no_position_read_never_ends_the_stop() {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    // First read: none. The stop waits, and the time of that read is kept.
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    *venue.positions.lock().unwrap() = vec![Ok(None)];
    let first = intent_for(&p);
    let step = run_intent(&venue, &p, &first).await;
    assert_eq!(step, Step::Waiting(POSITION_NOT_SEEN));
    assert!(settle(state, &first, &step, NOW));
    let kept = intents(state, safe()).remove(0);
    assert_eq!(kept.state, "waiting");
    assert_eq!(kept.no_position_seen_ms, Some(NOW));
    // Still none, but too soon after the first read: it keeps waiting, the first time kept.
    let soon = run_intent(&venue, &p, &kept).await;
    assert_eq!(soon, Step::Waiting(POSITION_NOT_SEEN));
    assert!(settle(state, &kept, &soon, NOW + 1_000));
    assert_eq!(intents(state, safe())[0].no_position_seen_ms, Some(NOW));
    assert!(venue.submitted().is_empty());
    // The lagging read catches up: the position is there, the stop is placed, the mark is gone.
    *venue.positions.lock().unwrap() = vec![Ok(Some("2.5".into()))];
    let mut later = kept.clone();
    later.no_position_seen_ms = Some(NOW - NO_POSITION_RECHECK_MS);
    let placed = run_intent(&venue, &p, &later).await;
    assert!(matches!(placed, Step::Placed { .. }), "{placed:?}");
    assert!(settle(state, &later, &placed, NOW));
    let guarding = intents(state, safe()).remove(0);
    assert_eq!(guarding.state, "guarding");
    assert_eq!(guarding.no_position_seen_ms, None);
}

#[tokio::test]
async fn a_really_closed_position_still_ends_the_stop_on_the_second_read() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    *venue.positions.lock().unwrap() = vec![Ok(None)];
    let mut i = intent_for(&p);
    assert_eq!(
        run_intent(&venue, &p, &i).await,
        Step::Waiting(POSITION_NOT_SEEN)
    );
    i.no_position_seen_ms = Some(NOW - NO_POSITION_RECHECK_MS);
    assert_eq!(run_intent(&venue, &p, &i).await, Step::Stale("no_position"));
    assert!(venue.submitted().is_empty(), "nothing sent either way");
}

fn d(t: &str) -> WireDecimal {
    WireDecimal::parse(t).unwrap()
}

/// Averaging down past the stop: 1 held at 100, 1 more bought at 80, a 5% stop. The new average
/// entry is 90, so the stop would be at 85.5, above the price of 80: placed after the fill it
/// would close the whole position at once. The preview refuses it, in the stop tool's words.
#[test]
fn a_percent_stop_already_past_the_price_after_averaging_down_is_refused_at_the_preview() {
    assert_eq!(
        average_after_add(&d("1"), &d("100"), &d("1"), &d("80")).map(|a| a.value_cmp(&d("90"))),
        Some(std::cmp::Ordering::Equal)
    );
    let at = crossed_after_add(
        500,
        true,
        "1",
        &d("100"),
        &d("1"),
        &d("80"),
        &d("80"),
        None,
        2,
    )
    .expect("crossed");
    let CrossedAt::Mark(trigger) = &at else {
        panic!("{at:?}")
    };
    assert_eq!(trigger.value_cmp(&d("85.5")), std::cmp::Ordering::Equal);
    let r = crossed_refusal("HYPE", &d("80"), None, &at);
    assert_eq!(r.state, "already_crossed");
    assert!(
        r.sentence.contains("would close your position right away"),
        "{}",
        r.sentence
    );
    assert!(
        r.sentence.contains("Nothing was prepared"),
        "{}",
        r.sentence
    );
    // A short, the same the other way: -1 at 100, 1 more sold at 120: average 110, stop 115.5.
    assert!(
        crossed_after_add(
            500,
            false,
            "-1",
            &d("100"),
            &d("1"),
            &d("120"),
            &d("120"),
            None,
            2
        )
        .is_some()
    );
    // Adding near the entry leaves the stop below the price: not refused.
    assert!(
        crossed_after_add(
            500,
            true,
            "1",
            &d("100"),
            &d("1"),
            &d("98"),
            &d("98"),
            None,
            2
        )
        .is_none()
    );
}

/// After the fill, a percentage stop that a read puts past the price waits for a second read
/// (the first can still show the old average entry); nothing is sent on the first.
#[tokio::test]
async fn a_crossed_percent_stop_waits_for_a_second_read_before_it_is_sent() {
    let p = preview_of(StopAsk::Percent(500), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    // Entry 40, 5%: stop at 38; the price is 37.
    let venue = venue_with("2.5", "37", entry("filled", "0.0", "2.5", NOW - 500));
    let first = intent_for(&p);
    let step = run_intent(&venue, &p, &first).await;
    assert_eq!(step, Step::Waiting(CROSSED_RECHECK));
    assert!(venue.submitted().is_empty());
    assert!(settle(state, &first, &step, NOW));
    let kept = intents(state, safe()).remove(0);
    assert_eq!(kept.crossed_seen_ms, Some(NOW));
    // Too soon: still waiting, the first time kept.
    let soon = run_intent(&venue, &p, &kept).await;
    assert_eq!(soon, Step::Waiting(CROSSED_RECHECK));
    assert!(settle(state, &kept, &soon, NOW + 1_000));
    assert_eq!(intents(state, safe())[0].crossed_seen_ms, Some(NOW));
    assert!(venue.submitted().is_empty());
}

/// A second read that still puts it past the price sends it, as before (it fires at once); a read
/// that reflects the fill and puts it below the price places it at once and forgets the mark.
#[tokio::test]
async fn a_second_read_sends_the_crossed_stop_and_a_fresh_read_places_it_normally() {
    let p = preview_of(StopAsk::Percent(500), NOW - 1_000);
    let venue = venue_with("2.5", "37", entry("filled", "0.0", "2.5", NOW - 500));
    let mut later = intent_for(&p);
    later.crossed_seen_ms = Some(NOW - NO_POSITION_RECHECK_MS);
    let sent = run_intent(&venue, &p, &later).await;
    assert!(
        matches!(sent, Step::Placed { crossed: true, .. }),
        "{sent:?}"
    );
    // The read caught up with a lower average entry: stop at 34.2 below the price of 37.
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let venue = venue_with("2.5", "37", entry("filled", "0.0", "2.5", NOW - 500));
    *venue.entry_px.lock().unwrap() = "36".into();
    let mut seen = intent_for(&p);
    seen.crossed_seen_ms = Some(NOW);
    let placed = run_intent(&venue, &p, &seen).await;
    assert!(
        matches!(placed, Step::Placed { crossed: false, .. }),
        "{placed:?}"
    );
    assert!(settle(state, &seen, &placed, NOW + 1_000));
    assert_eq!(intents(state, safe())[0].crossed_seen_ms, None);
}

/// A resting limit that averages down: 1 held at 100, the price 92, a limit buy of 1 at 80 with a
/// 5% stop. The average after the fill is 90, the stop 85.5: above the fill price, so the whole
/// position would close as soon as the order fills. Refused at the preview, in the limit's words;
/// a short the same the other way; a limit near the entry is not refused.
#[test]
fn a_percent_stop_past_the_limit_price_of_a_resting_add_is_refused_at_the_preview() {
    let at = crossed_after_add(
        500,
        true,
        "1",
        &d("100"),
        &d("1"),
        &d("80"),
        &d("92"),
        Some(&d("80")),
        2,
    )
    .expect("crossed at the limit");
    let CrossedAt::Limit(trigger) = &at else {
        panic!("{at:?}")
    };
    assert_eq!(trigger.value_cmp(&d("85.5")), std::cmp::Ordering::Equal);
    let r = crossed_refusal("HYPE", &d("92"), Some(&d("80")), &at);
    assert_eq!(r.state, "already_crossed");
    assert!(
        r.sentence.starts_with("Your order would fill at $80"),
        "{}",
        r.sentence
    );
    assert!(
        r.sentence
            .contains("would close your position as soon as it fills"),
        "{}",
        r.sentence
    );
    assert!(
        r.sentence.contains("give the stop as a price instead"),
        "{}",
        r.sentence
    );
    // Short: -1 held at 100, the price 108, a limit sell of 1 at 120: average 110, stop 115.5.
    assert!(matches!(
        crossed_after_add(
            500,
            false,
            "-1",
            &d("100"),
            &d("1"),
            &d("120"),
            &d("108"),
            Some(&d("120")),
            2
        ),
        Some(CrossedAt::Limit(_))
    ));
    // A limit near the entry: 1 at 100, the price 99, a limit buy of 1 at 98: stop 94.05.
    assert!(
        crossed_after_add(
            500,
            true,
            "1",
            &d("100"),
            &d("1"),
            &d("98"),
            &d("99"),
            Some(&d("98")),
            2
        )
        .is_none()
    );
}

/// The review finds the stop given with an entry call, before the confirm (pending) and after it
/// (the intent's confirmed preview), and says it in the preview's words.
#[test]
fn the_review_finds_the_stop_given_with_its_order() {
    let d = tempfile::tempdir().unwrap();
    let safe = alloy::primitives::Address::repeat_byte(3);
    let spec = serde_json::json!({"kind":"harvest","action":"hl.place_limit_order.BTC",
        "params":{"is_buy":true,"limit_px":"81000000000","sz":"10","reduce_only":false,"tif":"3","slot":"0"}});
    let parsed: crate::writes::CallSpec = serde_json::from_value(spec).unwrap();
    let call = serde_json::to_value(&parsed).unwrap();
    let stored = serde_json::to_string(&parsed).unwrap();
    let preview = StopPreview {
        safe,
        chain_id: 999,
        coin: "BTC".into(),
        asset: 0,
        sz_decimals: 5,
        entry_is_buy: true,
        entry_cloid: "0x01".into(),
        entry_tif: "Ioc".into(),
        entry_call_hash: call_hash(&call),
        stop_price: None,
        stop_percent_bps: Some(500),
        whole_position: false,
        created_at_ms: 1,
    };
    assert!(stop_for_call(d.path(), safe, &stored).is_none());
    save_pending(d.path(), &call, &preview).unwrap();
    let found = stop_for_call(d.path(), safe, &stored).unwrap();
    let line = review_stop_line(&found).unwrap();
    assert!(
        line.starts_with("Stop-loss: once this order fills, Orbit places a stop-loss 5"),
        "{line}"
    );
    assert!(line.contains("below your average entry price"), "{line}");
    assert!(
        line.contains("Orbit places the stop after your order fills"),
        "{line}"
    );
    // After the confirm the pending file is gone; the intent's preview still answers.
    confirm(d.path(), safe, &call, 2).unwrap().unwrap();
    assert!(stop_for_call(d.path(), safe, &stored).is_some());
    // Another call: nothing.
    let other = stored.replace("\"10\"", "\"11\"");
    assert!(stop_for_call(d.path(), safe, &other).is_none());
}

/// A review that sends a perp order wakes the stop watch at once, and the looks that follow come
/// within seconds, never at the background pace (a minute, five on Low).
#[tokio::test]
async fn a_reviewed_send_wakes_the_stop_pass_at_once() {
    crate::pipeline::reviewed_send_done();
    tokio::time::timeout(
        std::time::Duration::from_millis(50),
        crate::pipeline::reviewed_send_waited(),
    )
    .await
    .expect("the wake is there for the stop watch");
    use crate::tools::perp_stops::stop_pass_wait;
    let s = |n| std::time::Duration::from_secs(n);
    assert_eq!(stop_pass_wait(300, None), s(300));
    assert_eq!(stop_pass_wait(300, Some(0)), s(2));
    assert_eq!(stop_pass_wait(300, Some(1)), s(5));
    assert_eq!(stop_pass_wait(300, Some(3)), s(30));
    assert_eq!(stop_pass_wait(300, Some(4)), s(300), "then the pace again");
    assert_eq!(
        stop_pass_wait(1, Some(0)),
        s(1),
        "never slower than the pace"
    );
}

/// The pass that reads the review as sent also asks for the stop when the fill is there: the
/// stop is requested in the same pass as the send's fill, not one pass later.
#[tokio::test]
async fn the_pass_that_sees_the_reviews_send_and_its_fill_places_the_stop() {
    let p = preview_of(price("38"), NOW - 10 * 60_000);
    let now_s = (NOW / 1000) as i64;
    assert_eq!(
        review_next(Some("executed"), now_s + 600, now_s),
        ReviewNext::Sent
    );
    // What that pass does on Sent: the send moment is now, then the stop step at once.
    let mut i = intent_for(&p);
    i.state = "waiting".into();
    i.sent_at_ms = Some(NOW);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW));
    assert!(matches!(
        run_intent(&venue, &p, &i).await,
        Step::Placed { .. }
    ));
}

/// W2: every stop-loss not yet on Hyperliquid is listed from its intent file, with its plain state:
/// in review, waiting for its fill, held by a stopped key, or not placed; a stop on the book isn't.
#[test]
fn every_stop_not_yet_on_hyperliquid_is_listed_with_its_plain_state() {
    use crate::tools::perp_stops::{waiting_state, waiting_stops};
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let p = preview_of(price("38"), NOW);
    let safe = p.safe;
    let call = serde_json::json!({"kind": "harvest", "action": "a", "params": {}});
    let mut p = p;
    p.entry_call_hash = call_hash(&call);
    save_pending(state, &call, &p).unwrap();
    let mut intent = confirm(state, safe, &call, NOW).unwrap().unwrap();
    // Waiting for its fill.
    let rows = waiting_stops(state, "hl", safe);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["safe"], "hl");
    assert_eq!(rows[0]["state"], "waiting_for_fill");
    assert_eq!(rows[0]["coin"], p.coin.as_str());
    assert_eq!(rows[0]["stop_price"], "38");
    assert_eq!(rows[0]["stop_percent"], serde_json::Value::Null);
    assert_eq!(rows[0]["order"]["client_order_id"], p.entry_cloid.as_str());
    assert_eq!(rows[0]["readable"], true);
    // Filled, but the read doesn't show the fill yet (#328): still waiting for its fill.
    intent.reason = Some("fill_not_seen".into());
    crate::tools::perp_stops::save_intent(state, &intent).unwrap();
    assert_eq!(
        waiting_stops(state, "hl", safe)[0]["state"],
        "waiting_for_fill"
    );
    assert_eq!(
        waiting_stops(state, "hl", safe)[0]["reason"],
        "fill_not_seen"
    );
    intent.reason = None;
    // In review (W2's case).
    intent.state = "in_review".into();
    crate::tools::perp_stops::save_intent(state, &intent).unwrap();
    assert_eq!(waiting_stops(state, "hl", safe)[0]["state"], "in_review");
    // Waiting, with Orbit's key stopped.
    intent.state = "waiting".into();
    crate::tools::perp_stops::save_intent(state, &intent).unwrap();
    crate::hl_agent::LocalStop::for_safe(state, safe)
        .engage()
        .unwrap();
    assert_eq!(
        waiting_stops(state, "hl", safe)[0]["state"],
        "waiting_key_stopped"
    );
    crate::hl_agent::LocalStop::for_safe(state, safe)
        .release()
        .unwrap();
    // On the book: not listed.
    intent.state = "guarding".into();
    intent.stop_oid = Some(9);
    crate::tools::perp_stops::save_intent(state, &intent).unwrap();
    assert!(waiting_stops(state, "hl", safe).is_empty());
    // A placement Hyperliquid turned down is retried: still waiting, never read as a review's no.
    intent.state = "waiting".into();
    intent.stop_oid = None;
    intent.reason = Some("rejected".into());
    crate::tools::perp_stops::save_intent(state, &intent).unwrap();
    let row = &waiting_stops(state, "hl", safe)[0];
    assert_eq!(row["state"], "waiting");
    assert_eq!(row["reason"], "placement_rejected_retrying");
    intent.reason = Some("unconfirmed".into());
    crate::tools::perp_stops::save_intent(state, &intent).unwrap();
    assert_eq!(
        waiting_stops(state, "hl", safe)[0]["reason"],
        "placement_unconfirmed_checking"
    );
    intent.state = "guarding".into();
    intent.stop_oid = Some(9);
    crate::tools::perp_stops::save_intent(state, &intent).unwrap();
    // The other plain states.
    let mut i = intent.clone();
    i.state = "waiting".into();
    i.reason = Some("position_unreadable".into());
    assert_eq!(waiting_state(&i, false), Some("waiting"));
    i.state = "refused".into();
    assert_eq!(waiting_state(&i, false), Some("refused"));
    i.state = "stale".into();
    assert_eq!(waiting_state(&i, true), Some("stale"));
}

/// R-B: a stop-loss that can't be placed (stale or refused) ends as not placed: one activity line,
/// a Needs-you notice for a week, the record kept 30 days, and never an item that stays for good.
/// Records an earlier release left stale or refused end on the next pass, even when Orbit can't
/// act on Hyperliquid here (no connection, no signer). An unreadable record is left as it is.
#[tokio::test]
async fn a_stop_that_cannot_be_placed_ends_with_a_week_long_notice() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
        s.machines.get_mut("demo").unwrap().chain = "hyperevm".into();
    })
    .await;
    let state = svc.settings().state_dir();
    let safe = svc.settings().machines["demo"].safe;
    let p = preview_of(price("38"), NOW - 10 * 60_000);
    let mut left = Vec::new();
    for (n, (st, why)) in [
        ("stale", "position_turned"),
        ("refused", "profit_side"),
        ("refused", "intent_unreadable"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut i = intent_for(&p);
        i.safe = safe;
        i.intent_id = format!("{}-{n}", i.intent_id);
        i.state = st.into();
        i.reason = Some(why.into());
        crate::tools::perp_stops::save_intent(&state, &i).unwrap();
        left.push(i);
    }
    let done = svc
        .perp_stop_pass_for("demo", None, std::time::Duration::from_secs(1))
        .await;
    assert_eq!(done.len(), 2, "the two readable ones end: {done:?}");
    let still: Vec<_> = intents(&state, safe);
    assert_eq!(still.len(), 1);
    assert_eq!(still[0].reason.as_deref(), Some("intent_unreadable"));
    let ended = not_placed(&state, safe);
    let mut reasons: Vec<_> = ended.iter().map(|n| n.reason.as_str()).collect();
    reasons.sort_unstable();
    assert_eq!(reasons, ["position_turned", "profit_side"]);
    // Needs you: a week-long notice for each, the old permanent item only for the unreadable one.
    let items = crate::owner::needs_sources::perp_stops_from_state(&svc.pipeline());
    let ids: Vec<_> = items.iter().map(|i| i.id.clone()).collect();
    for i in &left[..2] {
        assert!(
            ids.contains(&format!("perp-stop-not-placed:{}", i.intent_id)),
            "{ids:?}"
        );
        assert!(
            !ids.contains(&format!("perp-stop:{}", i.intent_id)),
            "{ids:?}"
        );
    }
    assert!(
        ids.contains(&format!("perp-stop:{}", left[2].intent_id)),
        "{ids:?}"
    );
    // Each reason has its own sentence, never the "didn't fill" default.
    for why in [
        "no_position",
        "position_turned",
        "profit_side",
        "no_usable_price",
        "preview_mismatch",
        "entry_mismatch",
    ] {
        let words = not_placed_sentence("HYPE", why);
        assert!(words.starts_with("Orbit didn't place the stop-loss for your HYPE order, because"));
        assert!(!words.contains("didn't fill"), "{why}: {words}");
    }
    assert!(not_placed_sentence("perp", "position_turned").contains("your perp order"));
}
