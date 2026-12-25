//! The stop given with a perp order, placed after the fill, against the fake exchange.
use super::*;
use crate::tools::perp_stops::{
    CONFIRM_WAIT, FILL_NOT_SEEN, next_pass_in_s, placed_after_fill_line,
    price_stop_crossed_at_preview,
};
use crate::tools::perp_stops::{
    CROSSED_RECHECK, EntryStatus, Intent, NO_POSITION_RECHECK_MS, POSITION_NOT_SEEN, ReviewNext,
    Step, StopAsk, StopPreview, call_hash, check_at_preview, checked_preview, confirm,
    end_without_stop, forget_pending, intents, not_placed, not_placed_sentence, pass_one,
    percent_bps, review_next, review_stop_line, save_pending, settle, step_json, stop_cloid,
    stop_cloid_gen, stop_for_call, trigger_from_percent,
};
use crate::tools::perp_stops::{CrossedAt, average_after_add, crossed_after_add, crossed_refusal};
use crate::tools::perp_stops::{IntentLock, PassHooks, intent_now, lock_intent, save_intent};
use crate::tools::perp_stops::{
    REFUSED_MAX_MS, Refusals, keeps_call_open, not_placed_detail, note_refusal, placed_answer,
    refusal_text,
};
use crate::tools::perp_stops::{STOP_ID_IN_USE, UNCONFIRMED_RECHECK, UNCONFIRMED_SETTLE_MS};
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
        size_before: None,
        created_at_ms: created,
    }
}

fn price(p: &str) -> StopAsk {
    StopAsk::Price(WireDecimal::parse(p).unwrap())
}

/// A send record that is always saved (the tests read the intent they pass in).
fn keep_record(_: &Intent) -> bool {
    true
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
        unconfirmed_ms: None,
        sends: None,
        step_overs: 0,
        blocked_by: None,
        idempotency_key: None,
        send_unknown_at_ms: None,
        refused: None,
        resize_ended_ms: None,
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
    pass_one(
        venue,
        &auth,
        &intent_for(p),
        Some(p),
        &key(),
        &nonces,
        &mut PassHooks::new(&keep_record),
    )
    .await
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
    // Turned: one read on the other side waits for a read that reflects the fill (#328); one at
    // least NO_POSITION_RECHECK_MS later still on the other side ends it, as before.
    *venue.positions.lock().unwrap() = vec![Ok(Some("-1".into()))];
    assert_eq!(
        run(&venue, &open_gates, &p).await,
        Step::Waiting(FILL_NOT_SEEN)
    );
    assert_eq!(
        run_intent(&venue, &p, &seen).await,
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
        pass_one(
            &venue,
            &auth,
            &intent_for(&p),
            None,
            &key(),
            &n,
            &mut PassHooks::new(&keep_record)
        )
        .await,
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
    assert!(confirm(state, safe(), &other, "k1", NOW).unwrap().is_none());
    let intent = confirm(state, safe(), &call, "k1", NOW).unwrap().unwrap();
    assert!(
        confirm(state, safe(), &call, "k2", NOW).unwrap().is_none(),
        "used once: another key never takes it"
    );
    // The same key (a retry of a send whose outcome is unknown) resumes the same intent; no new one.
    assert_eq!(
        confirm(state, safe(), &call, "k1", NOW + 5)
            .unwrap()
            .map(|i| i.intent_id),
        Some(intent.intent_id.clone())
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
            "idempotency_key",
            "intent_id",
            "preview_id",
            "reason",
            "safe",
            // What it signs is saved before each signing, to know its own stop later (#332).
            "sends",
            "state"
        ]
    );
    assert_eq!(
        on_disk["sends"],
        json!([]),
        "a new intent starts with no sends"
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
    assert!(confirm(state, safe(), &call, "k3", NOW).unwrap().is_none());
}

/// An order that differs in value from the one prepared with a stop is held back; one that only
/// spells the same values differently carries the stop.
#[test]
fn an_order_that_differs_from_the_one_with_a_stop_is_held_back() {
    use crate::tools::perp_stops::{close_not_sent, differs_from_prepared};
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let order = |px: Value, sz: &str, reduce: bool| {
        json!({"kind": "harvest", "action": "hl.place.HYPE", "swap_orders": [], "params": {
            "is_buy": true, "limit_px": px, "sz": sz, "reduce_only": reduce, "tif": "3", "slot": "0"}})
    };
    let prepared = order(json!("4500"), "250", false);
    let differs = |c: &Value| differs_from_prepared(state, safe(), c);
    // The size as a number, not text.
    let sized = |sz: u64| {
        let mut c = prepared.clone();
        c["params"]["sz"] = json!(sz);
        c
    };
    let hash = |c: &Value| crate::tools::perp_stops::call_hash(c);
    // A prepared call is already in the one spelling: its hash is that of its own bytes.
    assert_eq!(
        hash(&prepared),
        alloy::primitives::keccak256(serde_json::to_vec(&prepared).unwrap())
    );
    // Nothing prepared with a stop: nothing is held back.
    assert!(!differs(&prepared));

    let mut p = preview_of(price("38"), NOW);
    p.entry_call_hash = hash(&prepared);
    save_pending(state, &prepared, &p).unwrap();
    for same in [
        prepared.clone(),
        order(json!("4500.0"), "0250", false),
        order(json!(4500), "250", false),
        sized(250),
    ] {
        assert!(!differs(&same), "{same}");
        assert_eq!(hash(&same), hash(&prepared), "{same}");
    }
    for other in [
        order(json!("4501"), "250", false),
        order(json!("4500"), "251", false),
        order(json!("4500.1"), "250", false),
        sized(251),
    ] {
        assert!(differs(&other), "{other}");
        assert!(confirm(state, safe(), &other, "k0", NOW).unwrap().is_none());
    }
    // A reduce-only order, another market and a call that is no order are never held back.
    assert!(!differs(&order(json!("4501"), "250", true)));
    let mut elsewhere = order(json!("4501"), "250", false);
    elsewhere["action"] = json!("hl.place.ETH");
    assert!(!differs(&elsewhere));
    assert!(!differs(&json!({"kind": "swap", "quote_id": "q"})));

    // Another spelling is sent with the stop, and then no order waits any more.
    let changed = order(json!("4501"), "250", false);
    let respelled = order(json!("4500.0"), "250", false);
    let intent = confirm(state, safe(), &respelled, "k1", NOW)
        .unwrap()
        .unwrap();
    assert!(!differs(&changed));
    // Proven never sent: the stop waits for its order again.
    close_not_sent(state, &intent);
    assert!(differs(&changed));
    // Preparing the changed order without a stop is an answer too.
    forget_pending(state, safe(), &changed);
    assert!(!differs(&changed));
}

/// Execute asks before it sends, and only for a call that found no stop of its own.
#[test]
fn execute_holds_back_a_differing_order_before_its_send() {
    let src = include_str!("write_tools.rs");
    let body = &src[src.find("async fn execute_action(").unwrap()..];
    let confirm = body.find("perp_stops::confirm(").unwrap();
    let check = body.find("perp_stops::differs_from_prepared(").unwrap();
    let send = body.find("pipeline::execute_with_policy(").unwrap();
    assert!(confirm < check && check < send);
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
    pass_one(
        venue,
        &auth,
        &i,
        Some(p),
        &key(),
        &nonces,
        &mut PassHooks::new(&keep_record),
    )
    .await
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
    pass_one(
        venue,
        &auth,
        i,
        Some(p),
        &key(),
        &nonces,
        &mut PassHooks::new(&keep_record),
    )
    .await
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
        size_before: None,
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
    confirm(d.path(), safe, &call, "k1", 2).unwrap().unwrap();
    assert!(stop_for_call(d.path(), safe, &stored).is_some());
    // Another call: nothing.
    let other = stored.replace("\"10\"", "\"11\"");
    assert!(stop_for_call(d.path(), safe, &other).is_none());
    // Its stop is on the book: a later order with the same call is another order, with no stop.
    let mut i = intents(d.path(), safe).remove(0);
    i.state = "guarding".into();
    save_intent(d.path(), &i).unwrap();
    assert!(stop_for_call(d.path(), safe, &stored).is_none());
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
    // The same wake clears the stops a close left behind.
    let src = include_str!("perp_stops.rs");
    let arm = src.find("reviewed_send_waited() =>").unwrap();
    assert!(src[arm..][..200].contains("spawn_protection_sweeps_after_reviews()"));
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
    let mut intent = confirm(state, safe, &call, "k1", NOW).unwrap().unwrap();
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

/// Two passes on one waiting intent (execute's confirming pass and the background round): the one
/// that takes the intent's lock places the stop; the other is refused the lock while it is held,
/// then reads the record again under the lock, finds the stop by its client id and sends nothing.
#[tokio::test]
async fn two_passes_on_one_waiting_intent_send_the_stop_once() {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let waiting = intent_for(&p);
    save_intent(state, &waiting).unwrap();
    // Both passes listed the intent while it waited.
    let (seen_by_a, seen_by_b) = (waiting.clone(), waiting.clone());
    let a = lock_intent(state, safe(), &seen_by_a.intent_id);
    assert!(matches!(a, IntentLock::Held(_)));
    assert!(
        matches!(
            lock_intent(state, safe(), &seen_by_b.intent_id),
            IntentLock::Busy
        ),
        "the second pass leaves the intent while the first holds it"
    );
    let a_now = intent_now(state, safe(), &seen_by_a.intent_id).unwrap();
    let placed = run_intent(&venue, &p, &a_now).await;
    assert!(matches!(placed, Step::Placed { .. }), "{placed:?}");
    assert!(settle(state, &a_now, &placed, NOW));
    drop(a);
    // The second pass, next round: the lock is free, and the record it reads is the first one's.
    let b = lock_intent(state, safe(), &seen_by_b.intent_id);
    assert!(matches!(b, IntentLock::Held(_)));
    let b_now = intent_now(state, safe(), &seen_by_b.intent_id).unwrap();
    assert_eq!(b_now.state, "guarding");
    let again = run_intent(&venue, &p, &b_now).await;
    assert!(matches!(again, Step::Placed { .. }), "{again:?}");
    assert_eq!(venue.orders_sent(), 1, "one send for the two passes");
}

/// A pass that dies holding the lock never blocks the intent: the kernel releases a `flock` when its
/// holder exits, and a lock file left behind with no holder is taken at once.
#[cfg(unix)]
#[test]
fn a_lock_left_by_a_dead_process_does_not_block_the_intent() {
    use std::io::BufRead as _;
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let p = preview_of(price("38"), NOW - 1_000);
    let i = intent_for(&p);
    save_intent(state, &i).unwrap();
    // Take the lock once, so its file exists, and let it go.
    drop(lock_intent(state, safe(), &i.intent_id));
    let lock_file = walk(state)
        .into_iter()
        .find(|e| e.extension().is_some_and(|x| x == "lock"))
        .expect("the lock file next to the intent");
    // Another process holds it, as a pass in the other process would.
    let mut child = std::process::Command::new("perl")
        .arg("-e")
        .arg(r#"use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die; $| = 1; print "held\n"; sleep 60;"#)
        .arg(&lock_file)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line.trim(), "held");
    assert!(matches!(
        lock_intent(state, safe(), &i.intent_id),
        IntentLock::Busy
    ));
    // It dies without unlocking: the intent is free again, the file still there.
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(lock_file.exists());
    assert!(matches!(
        lock_intent(state, safe(), &i.intent_id),
        IntentLock::Held(_)
    ));
}

#[cfg(unix)]
fn walk(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

// ── #332: one stop per intent, even when two passes overlap ──────────────────────────────────────

/// The stop this test's pass sends for a 2.5 HYPE long with a stop at 38, as another pass's send
/// would put it on the book: same client id, side, size and trigger.
fn their_stop(p: &StopPreview, oid: u64, trigger: &str) -> OpenRow {
    let mut r = row(oid, Some(ProtectiveKind::StopLoss), trigger);
    r.cloid = Some(crate::hl_exchange::cloid_text(stop_cloid(
        &intent_for(p).intent_id,
    )));
    r
}

/// Two passes on one waiting intent under the lock, in either order: the one holding the lock
/// places the stop; the other is turned away while it is held, then reads the record again and
/// sends nothing.
async fn one_send_whichever_pass_holds_the_lock(first: &str) {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let waiting = intent_for(&p);
    save_intent(state, &waiting).unwrap();
    let held = lock_intent(state, safe(), &waiting.intent_id);
    assert!(
        matches!(held, IntentLock::Held(_)),
        "{first} takes the lock"
    );
    assert!(
        matches!(
            lock_intent(state, safe(), &waiting.intent_id),
            IntentLock::Busy
        ),
        "the other pass is turned away while {first} holds it"
    );
    let now = intent_now(state, safe(), &waiting.intent_id).unwrap();
    let placed = run_intent(&venue, &p, &now).await;
    assert!(matches!(placed, Step::Placed { .. }), "{placed:?}");
    assert!(settle(state, &now, &placed, NOW));
    drop(held);
    let other = lock_intent(state, safe(), &waiting.intent_id);
    assert!(matches!(other, IntentLock::Held(_)));
    let reread = intent_now(state, safe(), &waiting.intent_id).unwrap();
    assert_eq!(reread.state, "guarding");
    let again = run_intent(&venue, &p, &reread).await;
    assert!(matches!(again, Step::Placed { .. }), "{again:?}");
    assert_eq!(venue.orders_sent(), 1, "{first} sent the only stop");
}

#[tokio::test]
async fn the_background_round_holds_the_lock_and_execute_sends_nothing() {
    one_send_whichever_pass_holds_the_lock("the background round").await;
}

#[tokio::test]
async fn execute_holds_the_lock_and_the_background_round_sends_nothing() {
    one_send_whichever_pass_holds_the_lock("execute's confirming pass").await;
}

/// Without the lock's help (the lock file couldn't be opened): this pass's first book read is
/// empty, the other pass's stop lands before this one sends, and the read right before the send
/// adopts it. One stop, the other pass's oid.
#[tokio::test]
async fn a_matching_stop_that_lands_before_the_send_is_adopted_not_sent_again() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    venue
        .lands_on_read
        .lock()
        .unwrap()
        .push((2, their_stop(&p, 2001, "38.0")));
    let step = run_intent(&venue, &p, &intent_for(&p)).await;
    assert_eq!(
        step,
        Step::Placed {
            oid: 2001,
            crossed: false,
            generation: 0
        }
    );
    assert_eq!(
        venue.orders_sent(),
        0,
        "nothing sent: the stop was already there"
    );
}

/// A row with this stop's client id that is not the stop Orbit would send (another trigger) is
/// never taken as Orbit's: nothing is sent next to it, and it is left to the order watch.
#[tokio::test]
async fn a_row_with_our_id_but_another_trigger_is_not_adopted_and_nothing_is_sent() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    venue
        .lands_on_read
        .lock()
        .unwrap()
        .push((2, their_stop(&p, 2002, "30.0")));
    let step = run_intent(&venue, &p, &intent_for(&p)).await;
    assert_eq!(step, Step::Waiting(STOP_ID_IN_USE));
    assert_eq!(venue.orders_sent(), 0);
    // Other size or side: the same.
    for change in [
        (|r: &mut OpenRow| r.size = "1.0".into()) as fn(&mut OpenRow),
        |r: &mut OpenRow| r.is_buy = true,
    ] {
        let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
        let mut r = their_stop(&p, 2003, "38.0");
        change(&mut r);
        venue.lands_on_read.lock().unwrap().push((2, r));
        assert_eq!(
            run_intent(&venue, &p, &intent_for(&p)).await,
            Step::Waiting(STOP_ID_IN_USE)
        );
        assert_eq!(venue.orders_sent(), 0);
    }
}

/// A send with no answer (timed out) is remembered. Until UNCONFIRMED_SETTLE_MS after it, a pass
/// that doesn't find the stop signs nothing new; after it, the stop is sent again once. A first
/// send that lands late is found and kept, never doubled.
#[tokio::test]
async fn after_a_send_with_no_answer_nothing_new_is_signed_until_it_had_time_to_land() {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let mut venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    venue.on_submit = Box::new(|_, _| {});
    *venue.reply.lock().unwrap() = vec![Err("timed out".into())];
    let first = intent_for(&p);
    let step = run_intent(&venue, &p, &first).await;
    assert_eq!(step, Step::Unconfirmed);
    assert!(settle(state, &first, &step, NOW - 1_000));
    let kept = intents(state, safe()).remove(0);
    assert_eq!(kept.unconfirmed_ms, Some(NOW - 1_000));
    assert_eq!(venue.orders_sent(), 1);
    // One second later, still not on the book: wait, sign nothing.
    let soon = run_intent(&venue, &p, &kept).await;
    assert_eq!(soon, Step::Waiting(UNCONFIRMED_RECHECK));
    assert!(settle(state, &kept, &soon, NOW));
    let still = intents(state, safe()).remove(0);
    assert_eq!(
        still.unconfirmed_ms,
        Some(NOW - 1_000),
        "a wait keeps the send's time"
    );
    assert_eq!(
        venue.orders_sent(),
        1,
        "no second signature on the first re-read"
    );
    // Past the settle time and still not there (two reads in the pass): sent again, once.
    let mut later = still.clone();
    later.unconfirmed_ms = Some(NOW - UNCONFIRMED_SETTLE_MS);
    venue.on_submit = honest();
    let resent = run_intent(&venue, &p, &later).await;
    assert!(matches!(resent, Step::Placed { .. }), "{resent:?}");
    assert_eq!(venue.orders_sent(), 2);
    assert!(settle(state, &later, &resent, NOW));
    assert_eq!(intents(state, safe())[0].unconfirmed_ms, None);

    // The other way: the first send lands late. The next pass finds it and sends nothing.
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    *venue.reply.lock().unwrap() = vec![Err("timed out".into())];
    let mut venue = venue;
    venue.on_submit = Box::new(|_, _| {});
    let unanswered = run_intent(&venue, &p, &intent_for(&p)).await;
    assert_eq!(unanswered, Step::Unconfirmed);
    venue
        .book
        .lock()
        .unwrap()
        .push(their_stop(&p, 2004, "38.0"));
    let mut next = intent_for(&p);
    next.unconfirmed_ms = Some(NOW - 1_000);
    let found = run_intent(&venue, &p, &next).await;
    assert_eq!(
        found,
        Step::Placed {
            oid: 2004,
            crossed: false,
            generation: 0
        }
    );
    assert_eq!(venue.orders_sent(), 1, "the late first send is the stop");
}

/// A top-level "ok" whose order status is an error placed nothing: the pass says so (rejected)
/// and leaves the unconfirmed mark alone, so the next pass may try again at once.
#[tokio::test]
async fn an_order_refused_inside_an_ok_answer_is_read_as_refused() {
    let p = preview_of(price("38"), NOW - 1_000);
    let mut venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    venue.on_submit = Box::new(|_, _| {});
    *venue.reply.lock().unwrap() = vec![Ok(ExchangeOutcome {
        status: "ok",
        reason: None,
        raw: json!({"status":"ok","response":{"type":"order","data":{"statuses":[{"error":"Order could not be placed."}]}}}),
    })];
    let step = run_intent(&venue, &p, &intent_for(&p)).await;
    assert_eq!(step, Step::Waiting("rejected"));
    assert_eq!(venue.orders_sent(), 1);
}

/// The real answer to an accepted stop is the bare "waitingForTrigger": no oid, no error. The
/// stop is found on the book by what was sent.
#[tokio::test]
async fn a_waiting_for_trigger_answer_is_found_on_the_book() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    *venue.reply.lock().unwrap() = vec![Ok(ExchangeOutcome {
        status: "ok",
        reason: None,
        raw: json!({"status":"ok","response":{"type":"order","data":{"statuses":["waitingForTrigger"]}}}),
    })];
    let step = run_intent(&venue, &p, &intent_for(&p)).await;
    assert!(matches!(step, Step::Placed { .. }), "{step:?}");
    assert_eq!(venue.orders_sent(), 1);
}

// ── #332 N1: the first read of a pass takes only a row that can be the intent's own stop ─────────

/// The intent's own earlier stop, by the current or the next generation's client id.
fn own_stop(p: &StopPreview, generation: u32, oid: u64, trigger: &str, size: &str) -> OpenRow {
    let mut r = row(oid, Some(ProtectiveKind::StopLoss), trigger);
    r.cloid = Some(crate::hl_exchange::cloid_text(stop_cloid_gen(
        &intent_for(p).intent_id,
        generation,
    )));
    r.size = size.into();
    r
}

fn wrong_side(r: &mut OpenRow) {
    r.is_buy = true;
}
fn not_reduce_only(r: &mut OpenRow) {
    r.reduce_only = false;
}

/// Current generation: the intent's own stop of the live size is kept, whatever its trigger (an
/// earlier replacement can have kept a tighter one).
#[tokio::test]
async fn the_first_read_keeps_the_intents_own_stop_of_the_live_size_whatever_its_trigger() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    venue
        .book
        .lock()
        .unwrap()
        .push(own_stop(&p, 0, 3001, "39.0", "2.5"));
    let step = run_intent(&venue, &p, &intent_for(&p)).await;
    assert_eq!(
        step,
        Step::Placed {
            oid: 3001,
            crossed: false,
            generation: 0
        }
    );
    assert!(venue.submitted().is_empty());
}

/// Current generation: a row with the intent's id on the wrong side, or not reduce-only, is not
/// taken as its stop. Nothing is sent next to it and nothing cancels it: it is the order watch's.
/// A waiting intent keeps waiting; a guarding one reads its stop as gone, as when it fills.
#[tokio::test]
async fn the_first_read_leaves_a_row_with_our_current_id_that_cannot_be_ours_to_the_watch() {
    let p = preview_of(price("38"), NOW - 1_000);
    for change in [wrong_side as fn(&mut OpenRow), not_reduce_only] {
        let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
        let mut r = own_stop(&p, 0, 3002, "38.0", "2.5");
        change(&mut r);
        venue.book.lock().unwrap().push(r);
        let step = run_intent(&venue, &p, &intent_for(&p)).await;
        assert_eq!(step, Step::Waiting(STOP_ID_IN_USE));
        assert!(venue.submitted().is_empty(), "no send, no cancel");
        let mut guarding = intent_for(&p);
        guarding.state = "guarding".into();
        guarding.stop_oid = Some(3002);
        assert_eq!(run_intent(&venue, &p, &guarding).await, Step::Dropped);
        assert!(venue.submitted().is_empty(), "still no send, no cancel");
    }
}

/// Next generation: the intent's own replacement is kept, and the stop of the old size it
/// replaces is cancelled.
#[tokio::test]
async fn the_first_read_keeps_the_intents_own_replacement_and_retires_the_old_stop() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    venue.book.lock().unwrap().extend([
        own_stop(&p, 0, 3003, "38.0", "1.0"),
        own_stop(&p, 1, 3004, "38.0", "2.5"),
    ]);
    let step = run_intent(&venue, &p, &intent_for(&p)).await;
    assert_eq!(
        step,
        Step::Placed {
            oid: 3004,
            crossed: false,
            generation: 1
        }
    );
    let sent = venue.submitted();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["action"]["type"], "cancel");
    assert_eq!(sent[0]["action"]["cancels"][0]["o"], 3003);
}

/// Next generation: a row with the next generation's id on the wrong side, or not reduce-only,
/// is not taken as the replacement and nothing cancels it. The pass places the intent's stop
/// under its current id, as when there is no replacement.
#[tokio::test]
async fn the_first_read_leaves_a_row_with_our_next_id_that_cannot_be_ours_to_the_watch() {
    let p = preview_of(price("38"), NOW - 1_000);
    for change in [wrong_side as fn(&mut OpenRow), not_reduce_only] {
        let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
        let mut r = own_stop(&p, 1, 3005, "38.0", "2.5");
        change(&mut r);
        venue.book.lock().unwrap().push(r);
        let step = run_intent(&venue, &p, &intent_for(&p)).await;
        assert!(
            matches!(step, Step::Placed { generation: 0, .. }),
            "{step:?}"
        );
        let sent = venue.submitted();
        assert_eq!(sent.len(), 1, "one stop, no cancel");
        assert_eq!(sent[0]["action"]["type"], "order");
        assert!(venue.book.lock().unwrap().iter().any(|r| r.oid == 3005));
    }
}

// #332 F1/F2: what an intent signs is recorded before the signing; only a recorded row is its own.

/// An intent saved by 0.1.19, which records what it signs.
fn recording(p: &StopPreview) -> Intent {
    let mut i = intent_for(p);
    i.sends = Some(vec![]);
    i
}

/// This intent's stop id of generation `g` on a row.
fn on_id(mut r: OpenRow, p: &StopPreview, g: u32) -> OpenRow {
    r.cloid = Some(crate::hl_exchange::cloid_text(stop_cloid_gen(
        &intent_for(p).intent_id,
        g,
    )));
    r
}

fn cancels_sent(v: &Fake) -> usize {
    v.submitted()
        .iter()
        .filter(|b| b["action"]["type"] != "order")
        .count()
}

/// One pass with the given record writer: the step, whether it held the order watch's wait, and
/// the order it names as blocking its stop.
async fn pass_with(
    venue: &Fake,
    p: &StopPreview,
    i: &Intent,
    record: &(dyn Fn(&Intent) -> bool + Send + Sync),
) -> (Step, bool, Option<crate::hl_monitor::Foreign>) {
    let auth = authority(declared(Some(500)), &open_gates);
    let (_d, nonces) = nonces();
    let mut hooks = PassHooks::new(record);
    let step = pass_one(venue, &auth, i, Some(p), &key(), &nonces, &mut hooks).await;
    (step, hooks.placing.is_some(), hooks.blocked_by)
}

/// F1 (fork row N2): a row with the stop's id but another trigger lands right before the send. The
/// pass sends nothing and names it; the next pass, with the row on the book from its first read,
/// never takes it as Orbit's stop (it was never signed by this intent): it places Orbit's stop
/// under the next id, and leaves the other row alone.
#[tokio::test]
async fn a_row_with_our_id_and_another_trigger_is_never_taken_as_ours_on_a_later_pass() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    venue
        .lands_on_read
        .lock()
        .unwrap()
        .push((2, their_stop(&p, 2002, "30.0")));
    let i = recording(&p);
    let (step, placing, blocked) = pass_with(&venue, &p, &i, &keep_record).await;
    assert_eq!(step, Step::Waiting(STOP_ID_IN_USE));
    assert!(!placing, "nothing sent: the watch isn't held");
    assert_eq!(blocked.and_then(|f| f.oid), Some(2002));
    assert_eq!(venue.orders_sent(), 0);
    // The next pass: the row is there from the first read.
    let (step, placing, _) = pass_with(&venue, &p, &i, &keep_record).await;
    assert!(
        matches!(step, Step::Placed { generation: 1, oid, .. } if oid != 2002),
        "{step:?}"
    );
    assert!(placing, "a send holds the watch until its id is recorded");
    assert_eq!(venue.orders_sent(), 1);
    assert_eq!(cancels_sent(&venue), 0, "the other order is left alone");
    let sent = &venue.submitted()[0];
    assert_eq!(
        sent["action"]["orders"][0]["c"],
        crate::hl_exchange::cloid_text(stop_cloid_gen(&i.intent_id, 1)),
        "under the next id"
    );
}

/// F1: a send that answered late is still Orbit's: a row matching what the intent recorded
/// signing for that id is adopted, nothing is sent again.
#[tokio::test]
async fn a_late_row_of_a_recorded_send_is_adopted() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    venue
        .book
        .lock()
        .unwrap()
        .push(their_stop(&p, 2001, "38.0"));
    let mut i = recording(&p);
    i.sends = Some(vec![crate::tools::perp_stops::SentRecord {
        generation: 0,
        coin: "HYPE".into(),
        is_buy: false,
        size: "2.5".into(),
        trigger: "38".into(),
    }]);
    let (step, placing, _) = pass_with(&venue, &p, &i, &keep_record).await;
    assert_eq!(
        step,
        Step::Placed {
            oid: 2001,
            crossed: false,
            generation: 0
        }
    );
    assert!(!placing);
    assert_eq!(venue.orders_sent(), 0);
}

/// C1: an intent saved before 0.1.19 (no records) keeps the earlier rule and never steps over a
/// row with its id: it waits, and names the row for Needs you.
#[tokio::test]
async fn an_intent_from_before_the_records_never_steps_over() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let mut r = their_stop(&p, 2004, "38.0");
    r.is_buy = true;
    venue.book.lock().unwrap().push(r);
    let (step, _, blocked) = pass_with(&venue, &p, &intent_for(&p), &keep_record).await;
    assert_eq!(step, Step::Waiting(STOP_ID_IN_USE));
    assert_eq!(blocked.and_then(|f| f.oid), Some(2004));
    assert_eq!(venue.orders_sent(), 0);
}

/// F1: the sweep of earlier generations cancels only rows this intent recorded signing; a row
/// with an old id that Orbit never signed is never cancelled.
#[tokio::test]
async fn the_sweep_cancels_only_rows_this_intent_recorded() {
    let p = preview_of(price("38"), NOW - 1_000);
    let record = |g: u32, trigger: &str| crate::tools::perp_stops::SentRecord {
        generation: g,
        coin: "HYPE".into(),
        is_buy: false,
        size: "2.5".into(),
        trigger: trigger.into(),
    };
    for (old_recorded, cancels) in [(false, 0), (true, 1)] {
        let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
        venue.book.lock().unwrap().extend([
            on_id(their_stop(&p, 3000, "30.0"), &p, 0),
            on_id(their_stop(&p, 3001, "38.0"), &p, 1),
        ]);
        let mut i = recording(&p);
        i.state = "guarding".into();
        i.generation = 1;
        i.stop_oid = Some(3001);
        let mut sends = vec![record(1, "38")];
        if old_recorded {
            sends.push(record(0, "30"));
        }
        i.sends = Some(sends);
        let (step, _, _) = pass_with(&venue, &p, &i, &keep_record).await;
        assert_eq!(
            step,
            Step::Placed {
                oid: 3001,
                crossed: false,
                generation: 1
            }
        );
        assert_eq!(
            cancels_sent(&venue),
            cancels,
            "old row recorded: {old_recorded}"
        );
        assert_eq!(venue.orders_sent(), 0);
    }
}

/// F2: at most STEP_OVERS_MAX ids are stepped over; then the stop waits and names the order in
/// its way, and nothing is sent.
#[tokio::test]
async fn stepping_over_stops_after_two_ids() {
    let p = preview_of(price("38"), NOW - 1_000);
    for (done_before, steps) in [(1, true), (2, false)] {
        let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
        venue
            .book
            .lock()
            .unwrap()
            .push(their_stop(&p, 2005, "30.0"));
        let mut i = recording(&p);
        i.step_overs = done_before;
        let (step, _, blocked) = pass_with(&venue, &p, &i, &keep_record).await;
        if steps {
            assert!(
                matches!(step, Step::Placed { generation: 1, .. }),
                "{step:?}"
            );
            assert_eq!(venue.orders_sent(), 1);
        } else {
            assert_eq!(step, Step::Waiting(STOP_ID_IN_USE));
            assert_eq!(blocked.and_then(|f| f.oid), Some(2005));
            assert_eq!(venue.orders_sent(), 0);
        }
    }
}

/// C4: what is signed is saved first; a record that can't be saved sends nothing. A step-over is
/// counted in the same write.
#[tokio::test]
async fn a_send_whose_record_cannot_be_saved_is_not_sent() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let refuse = |_: &Intent| false;
    let (step, placing, _) = pass_with(&venue, &p, &recording(&p), &refuse).await;
    assert_eq!(step, Step::Waiting("record_unwritable"));
    assert!(!placing);
    assert_eq!(venue.orders_sent(), 0);

    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    venue
        .book
        .lock()
        .unwrap()
        .push(their_stop(&p, 2006, "30.0"));
    let saved: std::sync::Mutex<Vec<Intent>> = std::sync::Mutex::new(vec![]);
    let keep = |i: &Intent| {
        saved.lock().unwrap().push(i.clone());
        true
    };
    pass_with(&venue, &p, &recording(&p), &keep).await;
    let saved = saved.lock().unwrap();
    assert_eq!(saved.len(), 1, "saved once, before the one send");
    assert_eq!(saved[0].step_overs, 1);
    let rec = &saved[0].sends.as_ref().unwrap()[0];
    assert_eq!((rec.generation, rec.trigger.as_str()), (1, "38"));
    // XL-bc-exec-first: the same write marks the send unconfirmed, so a process that dies before
    // the answer leaves a mark the next process's order watch waits for.
    assert!(saved[0].unconfirmed_ms.is_some(), "marked before signing");
    let dir = tempfile::tempdir().unwrap();
    save_intent(dir.path(), &saved[0]).unwrap();
    let at = saved[0].unconfirmed_ms.unwrap();
    assert!(crate::tools::perp_stops::unconfirmed_send_recent(
        dir.path(),
        p.safe,
        at + 1
    ));
}

/// Needs you for a stop another order blocks: the order named as the orders alert names it, or
/// left out when it can't be read in full; never a placeholder.
#[test]
fn a_blocked_stop_names_the_order_in_its_way() {
    let dir = tempfile::tempdir().unwrap();
    let p = preview_of(price("38"), NOW - 1_000);
    let mut i = intent_for(&p);
    let mut f = crate::hl_monitor::Foreign {
        kind: "open_order".into(),
        coin: "HYPE".into(),
        oid: Some(9),
        tid: None,
        side: Some("A".into()),
        size: Some("2.5".into()),
        price: Some("30".into()),
        time_ms: 1_766_000_000_000,
    };
    i.blocked_by = Some(f.clone());
    let s = crate::tools::perp_stops::stop_id_in_use_sentence(dir.path(), &i);
    // No confirmed preview in this folder: the coin reads "perp".
    assert!(
        s.starts_with(
            "Another order on your Hyperliquid account is in the way of the stop-loss for your perp position: HYPE sell 2.5 at 30, "
        ),
        "{s}"
    );
    assert!(s.ends_with(
        "Orbit doesn't place its stop while that order is open, so this position has no stop-loss from Orbit until it is gone. Check your open orders on Hyperliquid."
    ));
    f.price = None;
    i.blocked_by = Some(f);
    let s = crate::tools::perp_stops::stop_id_in_use_sentence(dir.path(), &i);
    assert!(
        s.contains("for your perp position. Orbit doesn't place"),
        "{s}"
    );
    assert!(!s.contains('?'), "{s}");
    i.blocked_by = None;
    assert_eq!(
        crate::tools::perp_stops::stop_id_in_use_sentence(dir.path(), &i),
        s
    );
}

/// No double notice: while the orders alert or the stopped-key notice shows for the wallet, the
/// blocked-stop item doesn't.
#[test]
fn a_blocked_stop_is_not_said_twice() {
    use crate::owner::needs_sources::stop_blocked_said_already;
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let safe = alloy::primitives::Address::repeat_byte(4);
    assert!(!stop_blocked_said_already(state, safe));
    crate::hl_monitor::save_watch_for_tests(
        state,
        safe,
        &crate::hl_monitor::Watch {
            foreign: vec![crate::hl_monitor::Foreign {
                kind: "open_order".into(),
                coin: "HYPE".into(),
                oid: Some(9),
                tid: None,
                side: Some("A".into()),
                size: Some("2.5".into()),
                price: Some("30".into()),
                time_ms: 1,
            }],
            ..Default::default()
        },
    );
    assert!(stop_blocked_said_already(state, safe), "the orders alert");
    let other = alloy::primitives::Address::repeat_byte(5);
    assert!(!stop_blocked_said_already(state, other));
    crate::hl_agent::LocalStop::for_safe(state, other)
        .engage()
        .unwrap();
    assert!(stop_blocked_said_already(state, other), "the stopped key");
}

/// A stop held because Orbit's key is stopped isn't a second item beside the stopped-key notice or
/// the orders alert; it comes back once neither shows and it still waits for that reason. Every
/// other item is unaffected.
#[test]
fn a_stop_held_by_the_stopped_key_is_not_said_twice() {
    use crate::owner::needs_sources::{
        perp_stop_need_text, said_by_wallet_notice, stop_blocked_said_already,
    };
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let safe = alloy::primitives::Address::repeat_byte(6);
    let shown = |state_dir: &std::path::Path, st: &str, reason: &str| {
        !said_by_wallet_notice(stop_blocked_said_already(state_dir, safe), st, reason)
            && perp_stop_need_text(st, reason).is_some()
    };
    // Neither notice: the waiting stop is its own item.
    assert!(shown(state, "waiting", "stopped"));
    // The key stopped: the notice says it; the item is hidden.
    let stop = crate::hl_agent::LocalStop::for_safe(state, safe);
    stop.engage().unwrap();
    assert!(!shown(state, "waiting", "stopped"));
    // Items that aren't the same fact still show.
    assert!(shown(state, "stale", "no_position"));
    assert!(shown(state, "refused", "profit_side"));
    // The key resumed and no alert: the stop that still waits shows again.
    let cause = stop.cause().unwrap();
    assert!(stop.release_if_cause(&cause).unwrap());
    assert!(!stop_blocked_said_already(state, safe));
    assert!(shown(state, "waiting", "stopped"));
    // The orders alert alone hides it too.
    crate::hl_monitor::save_watch_for_tests(
        state,
        safe,
        &crate::hl_monitor::Watch {
            foreign: vec![crate::hl_monitor::Foreign {
                kind: "open_order".into(),
                coin: "HYPE".into(),
                oid: Some(9),
                tid: None,
                side: Some("A".into()),
                size: Some("2.5".into()),
                price: Some("30".into()),
                time_ms: 1,
            }],
            ..Default::default()
        },
    );
    assert!(!shown(state, "waiting", "stopped"));
    assert!(!shown(
        state,
        "waiting",
        crate::tools::perp_stops::STOP_ID_IN_USE
    ));
    // Without a notice, the pure rule hides nothing.
    for (st, reason) in [
        ("waiting", "stopped"),
        ("waiting", crate::tools::perp_stops::STOP_ID_IN_USE),
        ("stale", ""),
    ] {
        assert!(!said_by_wallet_notice(false, st, reason), "{st} {reason}");
    }
}

/// C3'a: while a send is unconfirmed, the background pass comes back just past the settle time
/// at every pace, so its late row is adopted (order id recorded) before the order watch's third
/// check; at Low pace (a pass every 300 s) too.
#[test]
fn an_unconfirmed_send_brings_the_pass_back_before_the_watch_judges() {
    use crate::tools::perp_stops::next_pass_in_s;
    use crate::watchdog_hyperliquid::READ_EVERY_S;
    let p = preview_of(price("38"), NOW - 1_000);
    let mut i = intent_for(&p);
    assert_eq!(next_pass_in_s(300, [&i], NOW), 300);
    i.unconfirmed_ms = Some(NOW);
    let wait = next_pass_in_s(300, [&i], NOW + 1_000);
    assert!(wait * 1_000 > UNCONFIRMED_SETTLE_MS, "{wait}");
    assert!(
        i64::try_from(wait).unwrap() < 2 * READ_EVERY_S,
        "adopted before the third check: {wait}"
    );
    assert_eq!(
        next_pass_in_s(5, [&i], NOW),
        5,
        "never slower than the pace"
    );
    // A mark as old as the watch's wait: the pass keeps its pace again (Security N1).
    let old = NOW + crate::tools::perp_stops::UNCONFIRMED_WATCH_MS;
    assert_eq!(next_pass_in_s(300, [&i], old), 300);
}

fn key_stopped() -> Result<(), Refusal> {
    Err(Refusal {
        state: "stopped",
        sentence: "stopped".into(),
        next: None,
    })
}

/// F2 (fork row N4a): the other order appears, and the pass places Orbit's stop under the next
/// id before the order watch stops Orbit's key; after the key is stopped, later passes keep that
/// stop: it stays on the book and is never cancelled. The reverse order: with the key stopped
/// first, the stop waits on "stopped", nothing is sent, and no blocking order is named (the
/// stopped-key notice says it; the blocked-stop item doesn't show).
#[tokio::test]
async fn a_stop_placed_past_another_order_stays_after_the_key_is_stopped() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let mut wrong_side = their_stop(&p, 2007, "38.0");
    wrong_side.is_buy = true;
    venue.book.lock().unwrap().push(wrong_side.clone());
    let saved: std::sync::Mutex<Option<Intent>> = std::sync::Mutex::new(None);
    let keep = |i: &Intent| {
        *saved.lock().unwrap() = Some(i.clone());
        true
    };
    let (step, _, _) = pass_with(&venue, &p, &recording(&p), &keep).await;
    let Step::Placed {
        oid, generation: 1, ..
    } = step
    else {
        panic!("{step:?}")
    };
    // What settle writes, then the watch stops the key: later passes keep the stop.
    let mut i = saved.lock().unwrap().clone().unwrap();
    i.state = "guarding".into();
    i.generation = 1;
    i.stop_oid = Some(oid);
    let auth = authority(declared(Some(500)), &key_stopped);
    let (_d, nonces) = nonces();
    for _ in 0..2 {
        let mut hooks = PassHooks::new(&keep_record);
        let again = pass_one(&venue, &auth, &i, Some(&p), &key(), &nonces, &mut hooks).await;
        assert_eq!(
            again,
            Step::Placed {
                oid,
                crossed: false,
                generation: 1
            }
        );
    }
    assert_eq!(
        cancels_sent(&venue),
        0,
        "Orbit's stop and the other order both stay"
    );
    assert!(venue.book.lock().unwrap().iter().any(|r| r.oid == oid));

    // Key stopped first.
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    venue.book.lock().unwrap().push(wrong_side);
    let mut hooks = PassHooks::new(&keep_record);
    let step = pass_one(
        &venue,
        &auth,
        &recording(&p),
        Some(&p),
        &key(),
        &nonces,
        &mut hooks,
    )
    .await;
    assert_eq!(step, Step::Waiting("stopped"));
    assert!(hooks.blocked_by.is_none());
    assert!(venue.submitted().is_empty());
}

// ── A send whose outcome is unknown keeps its stop-loss (Security case F/G) ─────────────────────

fn ledger() -> (tempfile::TempDir, crate::indexer::store::IndexerStore) {
    let d = tempfile::tempdir().unwrap();
    let s = crate::indexer::store::IndexerStore::open(&d.path().join("idx.sqlite3")).unwrap();
    (d, s)
}

fn op_row(key: &str, status: &str, tx: Option<&str>) -> crate::indexer::store::OperationRow {
    crate::indexer::store::OperationRow {
        id: key.into(),
        machine: "hl".into(),
        kind: "core_perp_order".into(),
        status: status.into(),
        reason_code: None,
        reason: None,
        remediation: None,
        tx_hash: tx.map(str::to_owned),
        created_unix: 1,
        updated_unix: 1,
        detail_json: "{}".into(),
    }
}

/// A confirmed intent for `call` under key `k1`, as execute writes it before the send.
fn confirmed_for(state: &std::path::Path, p: &StopPreview) -> (Value, Intent) {
    let call = json!({"kind": "manage_position", "mgmt_action": "x", "mgmt_params": {"slot": "0"}});
    let mut p = p.clone();
    p.entry_call_hash = crate::tools::perp_stops::call_hash(&call);
    save_pending(state, &call, &p).unwrap();
    let i = confirm(state, safe(), &call, "k1", NOW - 1_000)
        .unwrap()
        .unwrap();
    (call, i)
}

/// Only the ledger's proof that nothing went out closes the intent: no row, or a row with no
/// transaction whose status says so. Every outcome still unknown, or any transaction, keeps it.
#[test]
fn only_the_ledgers_proof_that_nothing_went_out_closes_the_intent() {
    use crate::reliability::status as st;
    let (_d, store) = ledger();
    assert!(crate::tools::perp_stops::nothing_sent(&store, "none"));
    for (status, sent) in [
        (st::NEVER_BROADCAST, false),
        (st::NOT_EXECUTED_ATTESTED, false),
        (st::NOT_ON_CHAIN, false),
        (st::CANCELLED, false),
        (st::SEND_UNCONFIRMED, true),
        (st::RECEIPT_UNCONFIRMED, true),
        (st::MANUAL_CHECK_REQUIRED, true),
        (st::PENDING, true),
        (st::EXECUTED, true),
        (st::EXECUTED_ATTESTED, true),
        // A refusal's own row: written only where nothing was in flight.
        (st::SIM_FAILED, false),
        (st::POLICY_DENIED, false),
        (st::PRECONDITION_MISSING, false),
        (st::REVIEW_EXPIRED, false),
        (st::RPC_UNAVAILABLE, false),
    ] {
        store
            .record_operation(&op_row(status, status, None))
            .unwrap();
        assert_eq!(
            crate::tools::perp_stops::nothing_sent(&store, status),
            !sent,
            "{status}"
        );
    }
    // A transaction is never "nothing sent", whatever the status says.
    store
        .record_operation(&op_row("tx", st::NEVER_BROADCAST, Some("0x01")))
        .unwrap();
    assert!(!crate::tools::perp_stops::nothing_sent(&store, "tx"));
}

/// Send response lost: the intent is kept (bounded from the error), the answer says so with the
/// sentence; when the entry arrives the stop is placed once.
#[tokio::test]
async fn a_lost_send_response_keeps_the_stop_and_places_it_once_the_entry_fills() {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let (_call, i) = confirmed_for(state, &p);
    let answer = crate::tools::perp_stops::keep_after_unknown_send(state, &i, NOW).await;
    assert_eq!(
        answer,
        json!({"state": "after_fill", "intent_id": i.intent_id,
               "sentence": "If this order went through, Orbit places its stop-loss once it fills."})
    );
    let kept = intent_now(state, safe(), &i.intent_id).unwrap();
    assert_eq!(kept.send_unknown_at_ms, Some(NOW));
    assert_eq!(
        kept.arrive_by_ms,
        Some(NOW + crate::tools::perp_stops::UNKNOWN_SEND_MAX_MS)
    );
    assert_eq!(kept.sent_at_ms, None);
    // The send did go through: the ledger says so, and the entry fills.
    let (_d, store) = ledger();
    store
        .record_operation(&op_row(
            "k1",
            crate::reliability::status::PENDING,
            Some("0x01"),
        ))
        .unwrap();
    assert!(!crate::tools::perp_stops::proven_not_sent(&kept, &store));
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let step = pass_as_the_service_runs_it(state, &venue, &p, &i.intent_id).await;
    assert!(matches!(step, Step::Placed { .. }), "{step:?}");
    pass_as_the_service_runs_it(state, &venue, &p, &i.intent_id).await;
    assert_eq!(venue.orders_sent(), 1, "placed once");
}

/// Keeping it failed (the intent is gone): the answer says "unconfirmed", never the sentence.
#[tokio::test]
async fn a_keep_that_could_not_be_written_never_promises_the_stop() {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let (_call, i) = confirmed_for(state, &p);
    crate::tools::perp_stops::close_intent(state, &i);
    let answer = crate::tools::perp_stops::keep_after_unknown_send(state, &i, NOW).await;
    assert_eq!(
        answer,
        json!({"state": "unconfirmed", "intent_id": i.intent_id})
    );
}

/// Send response lost, then the ledger proves it never went out: the intent closes quietly, no
/// stop, and the preview is pending again so a retry of the same call is confirmed with its stop.
#[tokio::test]
async fn a_lost_send_proven_never_sent_closes_quietly_and_a_retry_gets_its_stop() {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let (call, i) = confirmed_for(state, &p);
    let (_d, store) = ledger();
    // Confirmed, not yet sent: no row, and still never closed by the runner.
    assert!(!crate::tools::perp_stops::proven_not_sent(&i, &store));
    crate::tools::perp_stops::keep_after_unknown_send(state, &i, NOW).await;
    let kept = intent_now(state, safe(), &i.intent_id).unwrap();
    store
        .record_operation(&op_row(
            "k1",
            crate::reliability::status::SEND_UNCONFIRMED,
            None,
        ))
        .unwrap();
    assert!(
        !crate::tools::perp_stops::proven_not_sent(&kept, &store),
        "still unknown"
    );
    store
        .record_operation(&op_row(
            "k1",
            crate::reliability::status::NEVER_BROADCAST,
            None,
        ))
        .unwrap();
    assert!(crate::tools::perp_stops::proven_not_sent(&kept, &store));
    crate::tools::perp_stops::close_not_sent(state, &kept);
    assert!(intent_now(state, safe(), &i.intent_id).is_none());
    assert!(
        walk_not_placed(state).is_empty(),
        "no notice: nothing was promised"
    );
    let again = confirm(state, safe(), &call, "k2", NOW + 10).unwrap();
    assert!(again.is_some_and(|j| j.entry_cloid == i.entry_cloid));
}

fn walk_not_placed(state: &std::path::Path) -> Vec<std::path::PathBuf> {
    let d = state
        .join("perp-stops")
        .join(format!("{:x}", safe()))
        .join("not-placed");
    std::fs::read_dir(d)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect()
}

/// A same-key retry (a replay of the original, or its first real send) resumes the kept intent,
/// which watches the same entry id the retried call carries; the stop is placed once.
#[tokio::test]
async fn a_same_key_retry_resumes_the_kept_intent_and_places_one_stop() {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let (call, i) = confirmed_for(state, &p);
    crate::tools::perp_stops::keep_after_unknown_send(state, &i, NOW).await;
    let resumed = confirm(state, safe(), &call, "k1", NOW + 30_000)
        .unwrap()
        .unwrap();
    assert_eq!(resumed.intent_id, i.intent_id);
    assert_eq!(
        resumed.entry_cloid, p.entry_cloid,
        "the retried send carries this id"
    );
    // Another key, or another call, never takes it.
    assert!(confirm(state, safe(), &call, "k2", NOW).unwrap().is_none());
    let other = json!({"kind": "manage_position", "mgmt_action": "y"});
    assert!(confirm(state, safe(), &other, "k1", NOW).unwrap().is_none());
    // The retry's answer: the usual confirming pass, then the background round; one stop.
    let marked = crate::tools::perp_stops::record_sent(state, &resumed, NOW + 30_000).await;
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let step = pass_as_the_service_runs_it(state, &venue, &p, &marked.intent_id).await;
    assert!(matches!(step, Step::Placed { .. }), "{step:?}");
    pass_as_the_service_runs_it(state, &venue, &p, &i.intent_id).await;
    assert_eq!(venue.orders_sent(), 1);
}

/// Bound: the outcome stays unknown, the transaction never mines, the ledger never resolves. The
/// intent still ends by `never_arrived`, timed from the error: no stop, no waiting row left.
#[tokio::test]
async fn a_kept_intent_whose_entry_never_comes_still_ends() {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let (_call, i) = confirmed_for(state, &p);
    let at = NOW - crate::tools::perp_stops::UNKNOWN_SEND_MAX_MS - 1;
    crate::tools::perp_stops::keep_after_unknown_send(state, &i, at).await;
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    *venue.entry.lock().unwrap() = vec![Ok(None)];
    let step = pass_as_the_service_runs_it(state, &venue, &p, &i.intent_id).await;
    assert_eq!(step, Step::Dropped);
    assert_eq!(venue.orders_sent(), 0);
    assert!(
        intent_now(state, safe(), &i.intent_id).is_none(),
        "no waiting row left"
    );
}

// ── One Orbit stop when the background pass acts before execute's confirming pass ──────────────

/// One pass as `perp_stop_pass_for` runs it: the intent's lock, the record read again under it,
/// the send records the pass saved copied back, then `settle`.
async fn pass_as_the_service_runs_it(
    state: &std::path::Path,
    venue: &Fake,
    p: &StopPreview,
    id: &str,
) -> Step {
    let _held = lock_intent(state, safe(), id);
    let mut i = intent_now(state, safe(), id).expect("the intent is open");
    let saved = std::sync::Mutex::new(None::<Intent>);
    let record = |x: &Intent| {
        let ok = save_intent(state, x).is_ok();
        if ok {
            *saved.lock().unwrap() = Some(x.clone());
        }
        ok
    };
    let (step, _, _) = pass_with(venue, p, &i, &record).await;
    if let Some(s) = saved.lock().unwrap().take() {
        i.sends = s.sends;
        i.step_overs = s.step_overs;
    }
    assert!(settle(state, &i, &step, NOW));
    step
}

/// Orbit's stop-loss rows for this intent resting on the book, by any of its ids.
fn orbit_stops_resting(venue: &Fake, i: &Intent) -> usize {
    let ids: Vec<String> = (0..=crate::tools::perp_stops::STEP_OVERS_MAX + 1)
        .map(|g| crate::hl_exchange::cloid_text(stop_cloid_gen(&i.intent_id, g)))
        .collect();
    let sent: Vec<String> = venue
        .submitted()
        .iter()
        .filter_map(|b| b["action"]["orders"][0]["c"].as_str().map(str::to_owned))
        .collect();
    venue
        .book
        .lock()
        .unwrap()
        .iter()
        .filter(|r| {
            r.cloid
                .as_ref()
                .is_some_and(|c| ids.contains(c) && (sent.contains(c) || r.oid == 2001))
        })
        .count()
}

/// Packages N1 on ad092b4: a matching row with this stop's id lands before the background pass's
/// send, which adopts it. Execute's confirming pass then runs under the lock: it must keep that
/// stop, never send another.
#[tokio::test]
async fn an_adopted_stop_is_kept_by_executes_confirming_pass() {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    venue
        .lands_on_read
        .lock()
        .unwrap()
        .push((2, their_stop(&p, 2001, "38.0")));
    let i = recording(&p);
    save_intent(state, &i).unwrap();
    // Execute's copy, from before the send.
    let executes = i.clone();
    let first = pass_as_the_service_runs_it(state, &venue, &p, &i.intent_id).await;
    assert!(matches!(first, Step::Placed { oid: 2001, .. }), "{first:?}");
    let marked = crate::tools::perp_stops::record_sent(state, &executes, NOW).await;
    let second = pass_as_the_service_runs_it(state, &venue, &p, &marked.intent_id).await;
    assert!(
        matches!(second, Step::Placed { oid: 2001, .. }),
        "{second:?}"
    );
    assert_eq!(venue.orders_sent(), 0, "the adopted stop is the one stop");
    assert_eq!(
        intent_now(state, safe(), &i.intent_id).unwrap().step_overs,
        0
    );
}

/// Packages N4a/N4b on ad092b4: another order holds the stop's first id, so the background pass
/// places the stop under the next id. Execute's confirming pass then runs under the lock: it must
/// find that stop as this intent's own and send nothing.
#[tokio::test]
async fn a_stepped_over_stop_is_kept_by_executes_confirming_pass() {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    venue
        .book
        .lock()
        .unwrap()
        .push(their_stop(&p, 2002, "30.0"));
    let i = recording(&p);
    save_intent(state, &i).unwrap();
    let executes = i.clone();
    let first = pass_as_the_service_runs_it(state, &venue, &p, &i.intent_id).await;
    assert!(
        matches!(first, Step::Placed { generation: 1, .. }),
        "{first:?}"
    );
    assert_eq!(venue.orders_sent(), 1);
    let marked = crate::tools::perp_stops::record_sent(state, &executes, NOW).await;
    let second = pass_as_the_service_runs_it(state, &venue, &p, &marked.intent_id).await;
    assert!(
        matches!(second, Step::Placed { generation: 1, .. }),
        "{second:?}"
    );
    assert_eq!(venue.orders_sent(), 1, "one send for both passes");
    assert_eq!(orbit_stops_resting(&venue, &i), 1);
    assert_eq!(
        intent_now(state, safe(), &i.intent_id).unwrap().step_overs,
        1,
        "never rises while the stop rests"
    );
}

/// The invariant, over every order of the background pass, execute's mark and the confirming pass,
/// with the stop's first id free, matching-and-landing (N1), or held by another order (N4): at most
/// one resting Orbit stop for the intent, and the step-over count never rises while it rests.
#[tokio::test]
async fn any_order_of_passes_and_the_mark_leaves_one_orbit_stop() {
    #[derive(Clone, Copy, Debug)]
    enum Book {
        Free,
        LandsMatching,
        HeldByAnother,
    }
    #[derive(Clone, Copy, Debug)]
    enum Order {
        PassMarkPass,
        MarkPassPass,
        PassPassMark,
        PassMarkPassPass,
    }
    for book in [Book::Free, Book::LandsMatching, Book::HeldByAnother] {
        for order in [
            Order::PassMarkPass,
            Order::MarkPassPass,
            Order::PassPassMark,
            Order::PassMarkPassPass,
        ] {
            let p = preview_of(price("38"), NOW - 1_000);
            let dir = tempfile::tempdir().unwrap();
            let state = dir.path();
            let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
            match book {
                Book::Free => {}
                Book::LandsMatching => venue
                    .lands_on_read
                    .lock()
                    .unwrap()
                    .push((2, their_stop(&p, 2001, "38.0"))),
                Book::HeldByAnother => venue
                    .book
                    .lock()
                    .unwrap()
                    .push(their_stop(&p, 2002, "30.0")),
            }
            let i = recording(&p);
            save_intent(state, &i).unwrap();
            let executes = i.clone();
            let steps: &[bool] = match order {
                // true: a pass; false: execute's mark.
                Order::PassMarkPass => &[true, false, true],
                Order::MarkPassPass => &[false, true, true],
                Order::PassPassMark => &[true, true, false],
                Order::PassMarkPassPass => &[true, false, true, true],
            };
            let mut resting_overs = None;
            for &is_pass in steps {
                if is_pass {
                    pass_as_the_service_runs_it(state, &venue, &p, &i.intent_id).await;
                } else {
                    crate::tools::perp_stops::record_sent(state, &executes, NOW).await;
                }
                assert!(orbit_stops_resting(&venue, &i) <= 1, "{book:?} {order:?}");
                let overs = intent_now(state, safe(), &i.intent_id).unwrap().step_overs;
                if orbit_stops_resting(&venue, &i) == 1 {
                    if let Some(before) = resting_overs {
                        assert_eq!(
                            overs, before,
                            "{book:?} {order:?}: step-overs rose while the stop rested"
                        );
                    }
                    resting_overs = Some(overs);
                }
            }
            assert_eq!(orbit_stops_resting(&venue, &i), 1, "{book:?} {order:?}");
            let now = intent_now(state, safe(), &i.intent_id).unwrap();
            assert_eq!(now.state, "guarding", "{book:?} {order:?}");
            assert_eq!(
                now.sent_at_ms,
                if matches!(order, Order::MarkPassPass) {
                    Some(NOW)
                } else {
                    None
                },
                "{book:?} {order:?}: the mark never rewrites a guarding record"
            );
        }
    }
}

/// The mark never brings back an intent a pass closed, and never touches a record that moved on.
#[tokio::test]
async fn the_mark_never_rewrites_or_recreates_the_record() {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let i = recording(&p);
    // Closed meanwhile: not written back.
    let seen = crate::tools::perp_stops::record_sent(state, &i, NOW).await;
    assert_eq!(seen.sent_at_ms, Some(NOW));
    assert!(intent_now(state, safe(), &i.intent_id).is_none());
    // Waiting: only the send time is set.
    save_intent(state, &i).unwrap();
    crate::tools::perp_stops::record_sent(state, &i, NOW).await;
    let mut expected = i.clone();
    expected.sent_at_ms = Some(NOW);
    assert_eq!(intent_now(state, safe(), &i.intent_id).unwrap(), expected);
}

/// Execute's close (reverted, dropped, or a failed execute) never ends an intent a pass already
/// guards: its stop is on the book and the pass owns it.
#[tokio::test]
async fn executes_close_leaves_a_guarding_intent_to_its_pass() {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let i = recording(&p);
    save_intent(state, &i).unwrap();
    pass_as_the_service_runs_it(state, &venue, &p, &i.intent_id).await;
    crate::tools::perp_stops::close_unless_guarding(state, &i).await;
    assert_eq!(
        intent_now(state, safe(), &i.intent_id).unwrap().state,
        "guarding"
    );
    // Still waiting: closed.
    let q = preview_of(price("38"), NOW - 2_000);
    let j = recording(&q);
    save_intent(state, &j).unwrap();
    crate::tools::perp_stops::close_unless_guarding(state, &j).await;
    assert!(intent_now(state, safe(), &j.intent_id).is_none());
}

/// Every write of an intent outside the pass runner goes through the locked update on a fresh
/// read: no `save_intent` or `close_intent` call anywhere else (creation in `confirm` aside).
#[test]
fn every_intent_write_outside_the_runner_is_locked_on_a_fresh_read() {
    // The functions that may write: creation, the locked updates, and the runner's own steps
    // (all under the intent's lock, on the record read again under it).
    const ALLOWED: [&str; 8] = [
        "confirm",
        // Called only from `close_unless_guarding` and the runner, both under the lock.
        "close_not_sent",
        "change_intent_now",
        "close_unless_guarding",
        "end_without_stop",
        "settle",
        "perp_stop_pass_for",
        "record_sent",
    ];
    for file in ["src/tools/perp_stops.rs", "src/tools/write_tools.rs"] {
        let src = std::fs::read_to_string(file).unwrap();
        // The whole file: the test modules live in their own files.
        let body = src.as_str();
        let mut current = "";
        let mut seen = 0;
        for line in body.lines() {
            let t = line.trim_start();
            if let Some(rest) = t
                .strip_prefix("pub(crate) async fn ")
                .or(t.strip_prefix("pub(crate) fn "))
                .or(t.strip_prefix("async fn "))
                .or(t.strip_prefix("fn "))
                .or(t.strip_prefix("pub async fn "))
                .or(t.strip_prefix("pub fn "))
            {
                current = rest.split(['(', '<']).next().unwrap_or("");
            }
            if t.starts_with("//") {
                continue;
            }
            for call in ["save_intent(", "close_intent("] {
                if t.contains(call) && !t.contains(&format!("fn {call}")) {
                    seen += 1;
                    assert!(
                        ALLOWED.contains(&current),
                        "{file}: `{call}` in `{current}` writes an intent outside the locked update: {t}"
                    );
                }
            }
        }
        if file.ends_with("perp_stops.rs") {
            assert!(seen >= 8, "the scan finds the runner's own writes ({seen})");
        }
    }
}

// ── #328: the first stop is taken from a read that reflects the fill ─────────────────────────────

/// An add to a long of 1.0: the preview read 1.0, the stop covers the whole position.
fn adding_preview(stop: StopAsk) -> StopPreview {
    let mut p = preview_of(stop, NOW - 1_000);
    p.whole_position = true;
    p.size_before = Some("1.0".into());
    p
}

/// `pass_one` with the clock at `now`.
async fn run_at(venue: &Fake, p: &StopPreview, i: &Intent, now: u64) -> Step {
    let clock = move || now;
    let mut auth = authority(declared(Some(500)), &open_gates);
    auth.now = &clock;
    let (_d, nonces) = nonces();
    pass_one(
        venue,
        &auth,
        i,
        Some(p),
        &key(),
        &nonces,
        &mut PassHooks::new(&keep_record),
    )
    .await
}

fn placed_size(venue: &Fake) -> String {
    let sent = only_orders(venue);
    assert_eq!(sent.len(), 1, "{sent:?}");
    sent[0]["orders"][0]["s"].as_str().unwrap().to_owned()
}

/// Sub-case 1: a first read still at the size from before the order waits, sends nothing; the
/// next read, showing the fill, places a stop of the whole new size.
#[tokio::test]
async fn a_first_read_at_the_size_before_the_order_waits_and_the_fill_read_places_the_whole_size() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let p = adding_preview(price("38"));
    let venue = venue_with("1.0", "45", entry("filled", "0.0", "1.5", NOW - 500));
    *venue.positions.lock().unwrap() = vec![Ok(Some("1.0".into())), Ok(Some("2.5".into()))];
    let first = intent_for(&p);
    let step = run_at(&venue, &p, &first, NOW).await;
    assert_eq!(step, Step::Waiting(FILL_NOT_SEEN));
    assert!(venue.submitted().is_empty());
    assert!(settle(state, &first, &step, NOW));
    let kept = intents(state, safe()).remove(0);
    assert_eq!(kept.no_position_seen_ms, Some(NOW));
    assert_eq!(kept.reason.as_deref(), Some(FILL_NOT_SEEN));
    // The confirming call's next pass, 1 s later, sees the fill.
    let step = run_at(&venue, &p, &kept, NOW + 1_000).await;
    assert!(
        matches!(step, Step::Placed { crossed: false, .. }),
        "{step:?}"
    );
    assert_eq!(placed_size(&venue), "2.5");
    assert!(settle(state, &kept, &step, NOW + 1_000));
    assert_eq!(intents(state, safe())[0].no_position_seen_ms, None);
}

/// Sub-case 1: a lag that lasts is never worse than 0.1.18: the first read at least
/// NO_POSITION_RECHECK_MS later places on what it reads, inside the confirming call's own wait.
#[tokio::test]
async fn a_lasting_lag_places_on_the_read_as_before_once_the_recheck_time_passed() {
    let p = adding_preview(price("38"));
    let venue = venue_with("1.0", "45", entry("filled", "0.0", "1.5", NOW - 500));
    let mut kept = intent_for(&p);
    kept.no_position_seen_ms = Some(NOW);
    kept.reason = Some(FILL_NOT_SEEN.into());
    assert_eq!(
        run_at(&venue, &p, &kept, NOW + NO_POSITION_RECHECK_MS - 1).await,
        Step::Waiting(FILL_NOT_SEEN)
    );
    let step = run_at(&venue, &p, &kept, NOW + NO_POSITION_RECHECK_MS).await;
    assert!(matches!(step, Step::Placed { .. }), "{step:?}");
    assert_eq!(placed_size(&venue), "1");
    // The confirming call re-runs the pass every second for CONFIRM_WAIT: the recheck falls
    // inside it with a second to spare, so an IOC entry's stop is placed in that call.
    assert!(CONFIRM_WAIT.as_millis() as u64 >= NO_POSITION_RECHECK_MS + 2 * 1_000);
}

/// Sub-case 1: a normal add whose first read already shows the fill is placed at once, exactly
/// as before; so is an older record with no size from the preview.
#[tokio::test]
async fn a_normal_add_whose_first_read_shows_the_fill_is_placed_at_once() {
    let p = adding_preview(price("38"));
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "1.5", NOW - 500));
    let step = run_at(&venue, &p, &intent_for(&p), NOW).await;
    assert!(
        matches!(step, Step::Placed { crossed: false, .. }),
        "{step:?}"
    );
    assert_eq!(placed_size(&venue), "2.5");
    let mut old = adding_preview(price("38"));
    old.size_before = None;
    let venue = venue_with("1.0", "45", entry("filled", "0.0", "1.5", NOW - 500));
    let step = run_at(&venue, &old, &intent_for(&old), NOW).await;
    assert!(matches!(step, Step::Placed { .. }), "{step:?}");
    assert_eq!(placed_size(&venue), "1");
}

/// Sub-case 1 only for a first stop: a resize takes the read as it is, and the stop already on
/// the book stays until a new one is placed.
#[tokio::test]
async fn a_resize_takes_the_read_as_it_is_and_keeps_the_stop_on_the_book() {
    let p = adding_preview(price("38"));
    let venue = venue_with("1.0", "45", entry("filled", "0.0", "1.5", NOW - 500));
    let mut on_book = row(4001, Some(ProtectiveKind::StopLoss), "38");
    on_book.cloid = Some(crate::hl_exchange::cloid_text(stop_cloid_gen(
        &intent_for(&p).intent_id,
        0,
    )));
    on_book.size = "1.0".into();
    venue.book.lock().unwrap().push(on_book);
    let mut guarding = intent_for(&p);
    guarding.state = "guarding".into();
    guarding.stop_oid = Some(4001);
    let step = run_at(&venue, &p, &guarding, NOW).await;
    assert_eq!(
        step,
        Step::Placed {
            oid: 4001,
            crossed: false,
            generation: 0
        }
    );
    assert!(
        venue.submitted().is_empty(),
        "nothing sent, nothing cancelled"
    );
    assert!(venue.book.lock().unwrap().iter().any(|r| r.oid == 4001));
}

/// Sub-case 2: a percent stop is taken from the average entry of the read that shows the fill,
/// not the older, higher one the lagging read shows: 5% of 36 is 34.2, not 38.
#[tokio::test]
async fn a_percent_stop_is_taken_from_the_average_entry_after_the_fill() {
    let p = adding_preview(StopAsk::Percent(500));
    let venue = venue_with("1.0", "45", entry("filled", "0.0", "1.5", NOW - 500));
    *venue.positions.lock().unwrap() = vec![Ok(Some("1.0".into())), Ok(Some("2.5".into()))];
    *venue.entry_px_reads.lock().unwrap() = vec!["40".into(), "36".into()];
    let mut i = intent_for(&p);
    assert_eq!(
        run_at(&venue, &p, &i, NOW).await,
        Step::Waiting(FILL_NOT_SEEN)
    );
    i.no_position_seen_ms = Some(NOW);
    let step = run_at(&venue, &p, &i, NOW + 1_000).await;
    assert!(matches!(step, Step::Placed { .. }), "{step:?}");
    let sent = only_orders(&venue);
    assert_eq!(sent[0]["orders"][0]["t"]["trigger"]["triggerPx"], "34.2");
    assert_eq!(sent[0]["orders"][0]["s"], "2.5");
}

/// Sub-case 3: one read on the other side waits; the next read on the entry's side places the
/// stop; a read on the other side at least NO_POSITION_RECHECK_MS later ends it as turned.
#[tokio::test]
async fn one_read_on_the_other_side_waits_before_the_stop_is_ended_as_turned() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("-1.0", "45", entry("filled", "0.0", "3.5", NOW - 500));
    *venue.positions.lock().unwrap() = vec![Ok(Some("-1.0".into())), Ok(Some("2.5".into()))];
    let mut i = intent_for(&p);
    assert_eq!(
        run_at(&venue, &p, &i, NOW).await,
        Step::Waiting(FILL_NOT_SEEN)
    );
    assert!(venue.submitted().is_empty());
    i.no_position_seen_ms = Some(NOW);
    let step = run_at(&venue, &p, &i, NOW + 1_000).await;
    assert!(matches!(step, Step::Placed { .. }), "{step:?}");
    assert_eq!(placed_size(&venue), "2.5");
    // Really turned: ended as before, once the recheck time passed.
    let venue = venue_with("-1.0", "45", entry("filled", "0.0", "3.5", NOW - 500));
    let mut i = intent_for(&p);
    i.no_position_seen_ms = Some(NOW);
    assert_eq!(
        run_at(&venue, &p, &i, NOW + 1_000).await,
        Step::Waiting(FILL_NOT_SEEN)
    );
    assert_eq!(
        run_at(&venue, &p, &i, NOW + NO_POSITION_RECHECK_MS).await,
        Step::Stale("position_turned")
    );
    assert!(venue.submitted().is_empty());
}

/// Sub-cases 1 and 3 off the confirming call: while a first stop waits for its fill read, the
/// background pass comes back after the recheck time, not after a whole cycle.
#[test]
fn the_background_pass_comes_back_after_the_recheck_while_a_fill_read_is_awaited() {
    let p = preview_of(price("38"), NOW - 1_000);
    let mut waiting = intent_for(&p);
    waiting.reason = Some(FILL_NOT_SEEN.into());
    let other = intent_for(&p);
    assert_eq!(next_pass_in_s(60, [&other], NOW), 60);
    assert_eq!(next_pass_in_s(300, [&other, &waiting], NOW), 3);
    assert_eq!(
        next_pass_in_s(2, [&waiting], NOW),
        2,
        "never slower than the interval"
    );
    assert_eq!(next_pass_in_s(60, std::iter::empty::<&Intent>(), NOW), 60);
}

/// Sub-case 4: a background pass that places a stop already past the price says it went off.
#[test]
fn a_stop_placed_past_the_price_in_the_background_says_it_went_off_at_once() {
    assert_eq!(
        placed_after_fill_line("BTC", false),
        "Stop-loss on BTC placed after the fill"
    );
    assert_eq!(
        placed_after_fill_line("BTC", true),
        "Stop-loss on BTC placed after the fill. The price was already past it, so it has most likely gone off already."
    );
}

/// Sub-case 5 (X6b): a price stop today's price is already past is refused at the preview with
/// the percent check's code and words; one on the loss side of the mark is not. A short the
/// same the other way.
#[test]
fn a_price_stop_the_mark_is_already_past_is_refused_at_the_preview() {
    let mark = WireDecimal::parse("47249").unwrap();
    let r = price_stop_crossed_at_preview(&price("47446"), true, &mark, "BTC").expect("refused");
    assert_eq!(r.state, "already_crossed");
    assert_eq!(
        r.sentence,
        "BTC is at $47,249.00 now, so a stop-loss at $47,446.00 would close your position right away. Nothing was prepared; if you want out now, use close instead."
    );
    assert!(price_stop_crossed_at_preview(&price("47000"), true, &mark, "BTC").is_none());
    assert!(price_stop_crossed_at_preview(&price("47000"), false, &mark, "BTC").is_some());
    assert!(price_stop_crossed_at_preview(&price("47500"), false, &mark, "BTC").is_none());
    assert!(
        price_stop_crossed_at_preview(&StopAsk::Percent(500), true, &mark, "BTC").is_none(),
        "a percent stop is judged by crossed_after_add"
    );
}

/// Sub-case 5 leaves 0.1.18's check alone: a resting long limit below the mark with a stop
/// between the limit and the mark is refused by the limit-price check exactly as before; a stop
/// below both passes both checks.
#[test]
fn a_resting_limit_below_the_mark_is_judged_as_in_0_1_18() {
    let mark = WireDecimal::parse("100").unwrap();
    let limit = WireDecimal::parse("95").unwrap();
    let between = price("97");
    let r = check_at_preview(&between, true, false, &limit, 2, None, "HYPE").unwrap_err();
    assert_eq!(r.state, "stop_on_profit_side");
    assert!(price_stop_crossed_at_preview(&between, true, &mark, "HYPE").is_none());
    let below = price("90");
    assert!(check_at_preview(&below, true, false, &limit, 2, None, "HYPE").is_ok());
    assert!(price_stop_crossed_at_preview(&below, true, &mark, "HYPE").is_none());
}

/// The fills watch's placing row (#280): the first stop, adopted or under a stepped id, gets the
/// intent's row; a stop placed in place of another while guarding gets its own, naming the old;
/// the stop already on record writes nothing.
#[test]
fn every_stop_that_comes_to_rest_has_one_placing_row() {
    use crate::tools::perp_stops::placing_row_for;
    let mut i = intent_for(&preview_of(price("38"), NOW - 1_000));
    i.state = "waiting".into();
    assert_eq!(placing_row_for(&i, 7), Some(None));
    i.state = "guarding".into();
    i.stop_oid = Some(7);
    assert_eq!(placing_row_for(&i, 7), None, "already on record");
    assert_eq!(placing_row_for(&i, 8), Some(Some(7)), "a replacement");
}

/// The slot of an entry that hasn't filled is never chosen for another order (Security): waiting
/// and in-review intents hold their entry's client id. A guarding intent's entry filled and is
/// never read again, so it frees the slot, as a closed one does.
#[test]
fn an_open_intents_slot_is_held() {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let mut i = intent_for(&p);
    let slot = u128::from_str_radix(p.entry_cloid.trim_start_matches("0x"), 16).unwrap();
    for st in ["waiting", "in_review"] {
        i.state = st.into();
        save_intent(state, &i).unwrap();
        assert_eq!(
            crate::tools::perp_stops::held_entry_slots(state, safe()).held,
            vec![slot],
            "{st}"
        );
    }
    i.state = "guarding".into();
    save_intent(state, &i).unwrap();
    assert!(
        crate::tools::perp_stops::held_entry_slots(state, safe())
            .held
            .is_empty()
    );
    crate::tools::perp_stops::close_intent(state, &i);
    assert!(
        crate::tools::perp_stops::held_entry_slots(state, safe())
            .held
            .is_empty()
    );
}

/// Three filled orders on one market, each with its stop on the book: a fourth order, the one that
/// closes the position, still gets a slot. Three entries still waiting use all three.
#[test]
fn three_resting_stops_never_use_up_a_markets_order_slots() {
    use crate::tools::perp_order::{SLOTS, cloid_for, pick_slot};
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let slot_for = |st: &str| {
        for slot in SLOTS {
            let mut p = preview_of(price("38"), NOW - 1_000);
            p.entry_cloid = crate::hl_exchange::cloid_text(cloid_for(p.asset, slot));
            let mut i = intent_for(&p);
            i.intent_id = format!("{}-{slot}", p.created_at_ms);
            i.state = st.into();
            save_intent(state, &i).unwrap();
        }
        assert_eq!(intents(state, safe()).len(), 3);
        let held = crate::tools::perp_stops::held_entry_slots(state, safe())
            .held
            .into_iter()
            .collect();
        pick_slot(None, 159, "HYPE", &held)
    };
    assert_eq!(slot_for("waiting").unwrap_err().state, "slots_full");
    assert_eq!(slot_for("guarding").unwrap(), 0);
}

/// A later order that reuses the slot of a guarding intent's entry (here a sell that hasn't
/// filled, then an id Hyperliquid can't read) never ends or changes that intent's stop.
#[tokio::test]
async fn a_guarding_stop_outlives_a_later_order_on_its_entrys_slot() {
    let p = preview_of(price("38"), NOW - 1_000);
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let old = placed_first(&venue, &p).await;
    let mut later = entry("open", "2.5", "2.5", NOW + 1_000);
    later.is_buy = false;
    for read in [Ok(Some(later)), Ok(None), Err("entry_unreadable")] {
        *venue.entry.lock().unwrap() = vec![read];
        match run_guarding(&venue, &p, old, 0).await {
            Step::Placed { oid, .. } => assert_eq!(oid, old),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(venue.orders_sent(), 1, "the first stop only");
}

/// Packages L1c: a placed stop's answer carries the size Orbit sent (`size`), as sent to the venue;
/// when the position read lags, that is the lagging size, said as sent and never compared.
#[tokio::test]
async fn a_placed_stops_answer_says_the_size_orbit_sent() {
    let p = preview_of(price("38"), NOW - 1_000);
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
    let i = recording(&p);
    save_intent(state, &i).unwrap();
    let step = pass_as_the_service_runs_it(state, &venue, &p, &i.intent_id).await;
    let now = intent_now(state, safe(), &i.intent_id).unwrap();
    let answer = crate::tools::perp_stops::placed_answer(&now, &step);
    assert_eq!(answer["state"], "placed");
    let sent = &venue.submitted()[0]["action"]["orders"][0]["s"];
    assert_eq!(&answer["size"], sent, "the size sent to the venue");
    // Not placed: no size.
    let waiting = crate::tools::perp_stops::placed_answer(&now, &Step::Waiting("entry_open"));
    assert!(waiting.get("size").is_none());
}

/// N9: when the record can't be saved, a step that sent nothing answers as a wait on the record,
/// never "unconfirmed"; a placed or unknown send stays "unconfirmed" (something may be out).
#[test]
fn an_unsaved_wait_never_reads_as_a_send() {
    use crate::tools::perp_stops::unsettled;
    for why in [
        "record_unwritable",
        "busy",
        "rejected",
        "entry_open",
        STOP_ID_IN_USE,
    ] {
        let v = step_json(Some(&unsettled(Step::Waiting(why))), "id-1");
        assert_eq!(v["state"], "after_fill", "{why}");
        assert_eq!(v["reason"], "record_unwritable", "{why}");
    }
    let placed = Step::Placed {
        oid: 7,
        crossed: false,
        generation: 0,
    };
    for s in [placed, Step::Unconfirmed] {
        assert_eq!(
            step_json(Some(&unsettled(s)), "id-1")["state"],
            "unconfirmed"
        );
    }
}

/// N9 case 5: execute's in-review mark. Nothing was sent in any case; an intent that already
/// ended answers not placed, so no stop is expected after the review approves the order.
#[test]
fn a_review_mark_on_an_ended_intent_never_promises_a_stop() {
    use crate::tools::perp_stops::review_mark_answer;
    let p = preview_of(price("38"), NOW - 1_000);
    let mut i = intent_for(&p);
    i.state = "in_review".into();
    assert_eq!(
        review_mark_answer(Ok(Some(i.clone())), "id-1")["state"],
        "in_review"
    );
    let v = review_mark_answer(Err(()), "id-1");
    assert_eq!(
        (v["state"].as_str(), v["reason"].as_str()),
        (Some("after_fill"), Some("record_unwritable"))
    );
    let gone = review_mark_answer(Ok(None), "id-1");
    assert_eq!(
        (gone["state"].as_str(), gone["reason"].as_str()),
        (Some("not_placed"), Some("stale"))
    );
    i.state = "guarding".into();
    assert_eq!(
        review_mark_answer(Ok(Some(i.clone())), "id-1")["state"],
        "placed"
    );
    i.state = "refused".into();
    i.reason = Some("market_not_covered".into());
    let ended = review_mark_answer(Ok(Some(i)), "id-1");
    assert_eq!(
        (ended["state"].as_str(), ended["reason"].as_str()),
        (Some("not_placed"), Some("market_not_covered"))
    );
}

/// [`run_intent`] with the hooks kept, to read what the pass noted.
async fn run_intent_gap(
    venue: &Fake,
    p: &StopPreview,
    i: &Intent,
    gap_ms: u64,
) -> (Step, Option<Option<String>>) {
    let auth = authority(declared(Some(500)), &open_gates);
    let (_d, nonces) = nonces();
    let mut hooks = PassHooks::new(&keep_record);
    hooks.refused_gap_ms = gap_ms;
    let step = pass_one(venue, &auth, i, Some(p), &key(), &nonces, &mut hooks).await;
    (step, hooks.refusal.take())
}

/// A refusal inside an "ok" answer and a top-level "rejected" both note the refusal with
/// Hyperliquid's words (sanitized), and nothing is sent again while the last refusal is newer than
/// the gap (the pace): one send per pass, never a burst within a call.
#[tokio::test]
async fn a_refused_stop_is_sent_once_a_pass_with_its_words_kept() {
    let p = preview_of(price("38"), NOW - 1_000);
    let refusing = |raw: ExchangeOutcome| {
        let mut venue = venue_with("2.5", "45", entry("filled", "0.0", "2.5", NOW - 500));
        venue.on_submit = Box::new(|_, _| {});
        *venue.reply.lock().unwrap() = vec![Ok(raw)];
        venue
    };
    let inner = refusing(ExchangeOutcome {
        status: "ok",
        reason: None,
        raw: json!({"status":"ok","response":{"type":"order","data":{"statuses":[{"error":"Order must have minimum value of $10. <b>"}]}}}),
    });
    let (step, refusal) = run_intent_gap(&inner, &p, &intent_for(&p), 58_000).await;
    assert_eq!(step, Step::Waiting("rejected"));
    assert_eq!(
        refusal,
        Some(Some("Order must have minimum value of $10. b".into()))
    );
    assert_eq!(inner.orders_sent(), 1);
    let top = refusing(ExchangeOutcome {
        status: "rejected",
        reason: Some("Too many cumulative requests sent".into()),
        raw: json!({"status":"err","response":"Too many cumulative requests sent"}),
    });
    let (step, refusal) = run_intent_gap(&top, &p, &intent_for(&p), 58_000).await;
    assert_eq!(step, Step::Waiting("rejected"));
    assert_eq!(
        refusal,
        Some(Some("Too many cumulative requests sent".into()))
    );
    // Refused a second ago: the next look within the pass sends nothing.
    let mut i = intent_for(&p);
    i.refused = Some(Refusals {
        first_ms: NOW - 1_000,
        last_ms: NOW - 1_000,
        text: None,
    });
    let quiet = refusing(ExchangeOutcome {
        status: "rejected",
        reason: None,
        raw: json!({}),
    });
    let (step, refusal) = run_intent_gap(&quiet, &p, &i, 58_000).await;
    assert_eq!((step, refusal), (Step::Waiting("rejected"), None));
    assert_eq!(quiet.orders_sent(), 0, "no send within the gap");
    // A pass later: sent again, once.
    i.refused = Some(Refusals {
        first_ms: NOW - 60_000,
        last_ms: NOW - 60_000,
        text: None,
    });
    let (_, refusal) = run_intent_gap(&quiet, &p, &i, 58_000).await;
    assert_eq!(refusal, Some(None));
    assert_eq!(quiet.orders_sent(), 1);
    // A refused step never keeps a call's quick loop going; other waits still do.
    assert!(!keeps_call_open(&Step::Waiting("rejected")));
    assert!(keeps_call_open(&Step::Waiting("busy")));
    assert!(keeps_call_open(&Step::Unconfirmed));
}

/// At every pace a stop Hyperliquid keeps refusing ends as not placed ("rejected") at the first
/// pass REFUSED_MAX_MS after the first refusal; an accepted send in between starts it over; a
/// guarding stop keeps the one on the book.
#[test]
fn a_refused_stop_ends_at_the_bound_at_every_pace() {
    let p = preview_of(price("38"), NOW - 1_000);
    for pace_s in [20u64, 60, 300] {
        let mut i = intent_for(&p);
        let mut t = NOW;
        let mut passes = 0;
        let end = loop {
            passes += 1;
            let step = note_refusal(&mut i, Some(Some("x".into())), Step::Waiting("rejected"), t);
            if step != Step::Waiting("rejected") {
                break (step, t);
            }
            t += pace_s * 1_000;
            assert!(passes < 100, "never ends at {pace_s} s");
        };
        assert_eq!(end.0, Step::Stale("rejected"), "{pace_s} s");
        assert!(end.1 - NOW >= REFUSED_MAX_MS && end.1 - NOW < REFUSED_MAX_MS + pace_s * 1_000);
        assert_eq!(i.refused.as_ref().unwrap().text.as_deref(), Some("x"));
    }
    // An accepted send in between clears it: the bound counts from the next refusal.
    let mut i = intent_for(&p);
    note_refusal(&mut i, Some(None), Step::Waiting("rejected"), NOW);
    note_refusal(&mut i, None, Step::Unconfirmed, NOW + 60_000);
    assert_eq!(i.refused, None);
    let later = NOW + REFUSED_MAX_MS + 1;
    assert_eq!(
        note_refusal(&mut i, Some(None), Step::Waiting("rejected"), later),
        Step::Waiting("rejected")
    );
    // Another wait (busy) keeps the clock; the words of the last refusal that had words stay.
    let mut i = intent_for(&p);
    note_refusal(
        &mut i,
        Some(Some("first".into())),
        Step::Waiting("rejected"),
        NOW,
    );
    note_refusal(&mut i, None, Step::Waiting("busy"), NOW + 1);
    note_refusal(&mut i, Some(None), Step::Waiting("rejected"), NOW + 2);
    assert_eq!(
        i.refused.as_ref().map(|r| (r.first_ms, r.text.clone())),
        Some((NOW, Some("first".into())))
    );
    // Guarding: never ended here.
    let mut g = intent_for(&p);
    g.state = "guarding".into();
    note_refusal(&mut g, Some(None), Step::Waiting("rejected"), NOW);
    assert_eq!(
        note_refusal(
            &mut g,
            Some(None),
            Step::Waiting("rejected"),
            NOW + REFUSED_MAX_MS
        ),
        Step::Waiting("rejected")
    );
}

/// The ended stop: the sentence (Needs you, activity), the agent's not_placed answer and the
/// waiting list carry the reason; Hyperliquid's words go to the agent only, sanitized.
#[test]
fn a_refused_stop_says_so_and_only_the_agent_gets_hyperliquids_words() {
    assert_eq!(
        not_placed_sentence("ETH", "rejected"),
        "Orbit didn't place the stop-loss for your ETH order, because Hyperliquid refused it."
    );
    let p = preview_of(price("38"), NOW - 1_000);
    let mut i = intent_for(&p);
    note_refusal(
        &mut i,
        Some(Some("Order has invalid price.".into())),
        Step::Waiting("rejected"),
        NOW,
    );
    let ended = note_refusal(
        &mut i,
        Some(None),
        Step::Waiting("rejected"),
        NOW + REFUSED_MAX_MS,
    );
    let v = placed_answer(&i, &ended);
    assert_eq!(v["state"], "not_placed");
    assert_eq!(v["reason"], "rejected");
    assert_eq!(v["hyperliquid_said"], "Order has invalid price.");
    let w = placed_answer(&i, &Step::Waiting("rejected"));
    assert_eq!(w["hyperliquid_said"], "Order has invalid price.");
    assert!(
        placed_answer(&i, &Step::Waiting("busy"))
            .get("hyperliquid_said")
            .is_none()
    );
    // Sanitizing: control and markup characters out, whitespace collapsed, at most 160.
    assert_eq!(
        refusal_text("a\u{0}b\n\t<script>`x`</script> [c](d)").as_deref(),
        Some("ab scriptx/script c(d)")
    );
    assert_eq!(refusal_text(&"y".repeat(400)).unwrap().chars().count(), 160);
    assert_eq!(refusal_text("<>\n"), None);
}

/// An end in a background pass reaches the agent through the "stop-loss wasn't placed" operation
/// row (`list_operations`), as every other not-placed outcome does: reason "rejected" and
/// Hyperliquid's words beside it. Other reasons carry no words.
#[test]
fn a_background_end_tells_the_agent_through_the_not_placed_row() {
    let p = preview_of(price("38"), NOW - 1_000);
    let mut i = intent_for(&p);
    note_refusal(
        &mut i,
        Some(Some("Order has invalid price.".into())),
        Step::Waiting("rejected"),
        NOW,
    );
    let d = not_placed_detail(&i, "ETH", "rejected");
    assert_eq!(d["reason"], "rejected");
    assert_eq!(d["hyperliquid_said"], "Order has invalid price.");
    assert_eq!(d["market"], "ETH-PERP");
    assert!(
        not_placed_detail(&i, "ETH", "no_position")
            .get("hyperliquid_said")
            .is_none()
    );
}

mod stop_says_why {
    //! #389: a stop-loss Orbit couldn't place is refused at prepare, one way on per wallet state.
    //! #390: one sent and waiting on the owner says so everywhere it shows.
    use super::*;
    use crate::packages::ProtectiveOrders;
    use crate::tools::perp_stops::{
        StopBlock, block_refusal, key_status_stop_line, sent_blocked_sentence, step_json,
        stop_block, waiting_for_key, waiting_stops,
    };

    fn declares(kinds: &[&str], grouping: &str) -> Result<Option<ProtectiveOrders>, &'static str> {
        Ok(Some(ProtectiveOrders {
            kinds: kinds.iter().map(|k| (*k).to_owned()).collect(),
            reduce_only: true,
            grouping: grouping.into(),
            market_slippage_bps: None,
            unlisted_market_slippage_bps: None,
        }))
    }

    /// The three wallets Product named, and the others, each give their own block; a wallet where
    /// everything is in place gives none. The order is the stop pass's: package, market, key.
    #[test]
    fn each_wallet_state_gives_its_own_block() {
        let sl = declares(&["sl"], "na");
        // (a) Perps 0.2.0: no stop-losses declared.
        assert_eq!(
            stop_block(&Ok(None), &[3], 3, false, false),
            Some(StopBlock::NeedsPackage)
        );
        assert_eq!(
            stop_block(&declares(&["tp"], "na"), &[3], 3, true, true),
            Some(StopBlock::NeedsPackage)
        );
        // (b1) 0.4.0 saved without Orbit's key.
        assert_eq!(
            stop_block(&sl, &[3], 3, false, false),
            Some(StopBlock::KeyNotAllowed)
        );
        // (b2) allowed, not on Hyperliquid yet.
        assert_eq!(
            stop_block(&sl, &[3], 3, false, true),
            Some(StopBlock::KeyNotAdded)
        );
        assert_eq!(
            stop_block(&sl, &[4], 3, true, true),
            Some(StopBlock::MarketNotCovered)
        );
        assert_eq!(
            stop_block(&declares(&["sl"], "both"), &[3], 3, true, true),
            Some(StopBlock::PackageConflict)
        );
        assert_eq!(
            stop_block(&Err("unreadable"), &[3], 3, true, true),
            Some(StopBlock::PackagesUnreadable)
        );
        // Everything in place: Orbit can place it.
        assert_eq!(stop_block(&sl, &[3], 3, true, false), None);
        // The package comes first: a key alone never hides a package that can't.
        assert_eq!(
            stop_block(&Ok(None), &[3], 3, true, true),
            Some(StopBlock::NeedsPackage)
        );
    }

    /// Each refusal prepares nothing, offers setting it up first and then the order without a
    /// stop-loss, names no tool to the person, and gives the agent the tool for the way on.
    #[test]
    fn each_refusal_says_both_ways_and_the_agent_gets_the_tool() {
        for (block, tool) in [
            (StopBlock::NeedsPackage, "get_perp_permissions"),
            (StopBlock::KeyNotAllowed, "save_perp_markets"),
            (StopBlock::KeyNotAdded, "run_activation_steps"),
            (StopBlock::MarketNotCovered, "save_perp_markets"),
            (StopBlock::PackageConflict, "list_packages"),
        ] {
            let r = block_refusal(block, "BTC");
            assert!(r.sentence.contains("Nothing was prepared."), "{block:?}");
            let first = r.sentence.find("Orbit page").unwrap_or(usize::MAX);
            let without = r.sentence.find("without").unwrap();
            assert!(first < without, "set-up way first: {block:?}");
            for word in ["Safe", "_", "prepare_perp_order", "signer"] {
                assert!(!r.sentence.contains(word), "{block:?}: {word}");
            }
            let next = r.next.unwrap();
            assert!(next.contains("prepare_perp_order again without stop_loss_price"));
            assert!(next.contains(tool), "{block:?}: {next}");
            assert!(r.state.starts_with("stop_"), "{}", r.state);
        }
        // (b2): the person isn't given a step they can't take before the first deposit.
        assert!(
            block_refusal(StopBlock::KeyNotAdded, "BTC")
                .sentence
                .contains("after the wallet's first deposit reaches Hyperliquid")
        );
        // (a): the package update alone isn't the whole way.
        assert!(
            block_refusal(StopBlock::NeedsPackage, "BTC")
                .sentence
                .contains("allowing Orbit's own Hyperliquid key")
        );
        assert!(
            block_refusal(StopBlock::MarketNotCovered, "BTC")
                .sentence
                .contains("stop-losses on BTC")
        );
    }

    /// A stop waiting on the owner says so in the execute answer; one that clears by itself
    /// doesn't. The sentence carries the two facts of placing it later.
    #[test]
    fn a_wait_on_the_owner_says_so_in_the_execute_answer() {
        for reason in [
            "needs_package",
            "signer_not_registered",
            "market_not_covered",
            "package_conflict",
        ] {
            let v = step_json(Some(&Step::Waiting(reason)), "i1");
            let s = v["sentence"].as_str().unwrap();
            assert!(s.starts_with("The order was sent, but Orbit can't place its stop-loss yet."));
            assert!(s.contains("still open on that side"), "{reason}");
            assert!(s.contains("goes off at once"), "{reason}");
            assert!(s.contains("the Orbit page"), "{reason}");
        }
        for reason in ["fill_not_seen", "entry_open", "busy", "entry_not_seen_yet"] {
            let v = step_json(Some(&Step::Waiting(reason)), "i1");
            assert!(v.get("sentence").is_none(), "{reason}");
        }
        assert!(sent_blocked_sentence(StopBlock::NeedsPackage).contains("allow Orbit's own"));
    }

    /// Needs you keeps a standing item for each wait on the owner, in this page's words; none for
    /// a wait that clears by itself.
    #[test]
    fn needs_you_keeps_an_item_for_each_wait_on_the_owner() {
        use crate::owner::needs_sources::perp_stop_need_text;
        for reason in [
            "needs_package",
            "signer_not_registered",
            "market_not_covered",
            "package_conflict",
            "packages_unreadable",
        ] {
            let t = perp_stop_need_text("waiting", reason).unwrap();
            assert!(t.contains("this page"), "{reason}: {t}");
            assert!(!t.contains("Orbit page"), "{reason}: {t}");
            assert!(!t.contains("Safe"), "{reason}: {t}");
        }
        for reason in [
            "fill_not_seen",
            "entry_open",
            "busy",
            "in_review",
            "rejected",
        ] {
            assert_eq!(perp_stop_need_text("waiting", reason), None, "{reason}");
        }
    }

    /// get_portfolio's row for a stop waiting on the owner has the person's sentence and the
    /// agent's next; a row waiting for its fill has neither.
    #[test]
    fn the_portfolio_row_gives_the_way_on() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let mut p = preview_of(price("38"), NOW);
        let safe = p.safe;
        let call = serde_json::json!({"kind": "harvest", "action": "a", "params": {}});
        p.entry_call_hash = call_hash(&call);
        save_pending(state, &call, &p).unwrap();
        let mut intent = confirm(state, safe, &call, "k1", NOW).unwrap().unwrap();
        let row = &waiting_stops(state, "hl", safe)[0];
        assert!(row.get("next").is_none() && row.get("sentence").is_none());
        intent.state = "waiting".into();
        intent.reason = Some("signer_not_registered".into());
        crate::tools::perp_stops::save_intent(state, &intent).unwrap();
        let row = &waiting_stops(state, "hl", safe)[0];
        assert!(
            row["next"]
                .as_str()
                .unwrap()
                .contains("run_activation_steps")
        );
        assert!(
            row["next"]
                .as_str()
                .unwrap()
                .contains("when that is done, it triggers at once")
        );
        assert!(
            !StopBlock::PackagesUnreadable
                .sent_next()
                .contains("try again in a minute")
        );
        assert!(
            row["sentence"]
                .as_str()
                .unwrap()
                .contains("Orbit's own Hyperliquid key")
        );
        assert_eq!(waiting_for_key(state, safe), 1);
    }

    /// The signer status says what it means for stop-losses, with the right plural.
    #[test]
    fn the_key_status_says_what_it_means_for_stop_losses() {
        assert_eq!(
            key_status_stop_line(false, 0),
            "Until Orbit's own key is on Hyperliquid, Orbit can't place stop-losses for this wallet."
        );
        assert!(key_status_stop_line(true, 0).contains("on Hyperliquid again"));
        assert!(
            key_status_stop_line(false, 1)
                .ends_with(" 1 stop-loss given with an order is waiting for it.")
        );
        assert!(
            key_status_stop_line(false, 3)
                .ends_with(" 3 stop-losses given with orders are waiting for it.")
        );
    }

    /// Guard: prepare_perp_order checks the stop can be placed before it records or promises it.
    #[test]
    fn prepare_checks_the_stop_before_it_records_or_promises_it() {
        let src = include_str!("perp_order.rs");
        let code = src.split("#[cfg(test)]").next().unwrap();
        let start = code
            .find("pub(crate) async fn prepare_perp_order(")
            .unwrap();
        let body = &code[start..];
        let check = body
            .find(".stop_placeable(")
            .expect("prepare checks the stop");
        let record = body.find("perp_stops::save_pending(").unwrap();
        let promise = body.find("perp_stops::preview_words(").unwrap();
        assert!(check < record && check < promise);
    }

    /// cancel_protection ends a waiting stop-loss: it closes as not placed, its waiting row and
    /// its standing Needs-you item go, the Activity row says the agent ended it, and nothing
    /// places it later when Orbit's key arrives.
    #[test]
    fn a_waiting_stop_ended_on_request_goes_everywhere_and_is_never_placed() {
        use crate::tools::perp_stops::{
            ENDED_ON_REQUEST, end_waiting_on_request, intents, not_placed, not_placed_sentence,
            waiting_cancel_hash, waiting_cancel_words, waiting_on_market,
        };
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let mut p = preview_of(price("38"), NOW);
        let safe = p.safe;
        let coin = p.coin.clone();
        let call = serde_json::json!({"kind": "harvest", "action": "a", "params": {}});
        p.entry_call_hash = call_hash(&call);
        save_pending(state, &call, &p).unwrap();
        let mut intent = confirm(state, safe, &call, "k1", NOW).unwrap().unwrap();
        intent.state = "waiting".into();
        intent.reason = Some("signer_not_registered".into());
        crate::tools::perp_stops::save_intent(state, &intent).unwrap();
        assert!(
            crate::owner::needs_sources::perp_stop_need_text("waiting", "signer_not_registered")
                .is_some()
        );
        let waiting = waiting_on_market(state, safe, &coin);
        assert_eq!(waiting.len(), 1);
        assert!(waiting_on_market(state, safe, "OTHER").is_empty());
        assert!(waiting_cancel_words(&waiting, &coin).contains("Orbit won't place it"));
        let bound = waiting_cancel_hash(safe, &coin, &waiting);
        assert_ne!(bound, waiting_cancel_hash(safe, &coin, &[]));
        // Ended.
        let ended = end_waiting_on_request(state, safe, &waiting, NOW + 1).unwrap();
        assert_eq!(ended.len(), 1);
        assert!(waiting_stops(state, "hl", safe).is_empty());
        assert!(
            intents(state, safe).is_empty(),
            "no intent: no pass, no Needs-you item"
        );
        let rec = not_placed(state, safe);
        assert_eq!(rec[0].reason, ENDED_ON_REQUEST);
        assert!(not_placed_sentence(&coin, ENDED_ON_REQUEST).contains("at your agent's request"));
        // Not a week-long "wasn't placed" item: the person ended it.
        assert!(!crate::owner::needs_sources::not_placed_shown(
            ENDED_ON_REQUEST,
            NOW,
            0
        ));
        assert!(crate::owner::needs_sources::not_placed_shown(
            "rejected", NOW, 0
        ));
        // The key arrives: nothing is left to place, and ending again ends nothing.
        assert!(waiting_on_market(state, safe, &coin).is_empty());
        assert!(
            end_waiting_on_request(state, safe, &waiting, NOW + 2)
                .unwrap()
                .is_empty()
        );
    }

    /// A stop a running pass holds is not ended: the cancel says busy and nothing changes.
    #[test]
    fn a_stop_a_pass_holds_is_not_ended() {
        use crate::tools::perp_stops::{
            IntentLock, end_waiting_on_request, intents, lock_intent, waiting_on_market,
        };
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let mut p = preview_of(price("38"), NOW);
        let safe = p.safe;
        let call = serde_json::json!({"kind": "harvest", "action": "a", "params": {}});
        p.entry_call_hash = call_hash(&call);
        save_pending(state, &call, &p).unwrap();
        let intent = confirm(state, safe, &call, "k1", NOW).unwrap().unwrap();
        let waiting = waiting_on_market(state, safe, &p.coin);
        let held = lock_intent(state, safe, &intent.intent_id);
        assert!(matches!(held, IntentLock::Held(_)));
        assert!(matches!(
            end_waiting_on_request(state, safe, &waiting, NOW),
            Err("busy")
        ));
        assert_eq!(intents(state, safe).len(), 1);
    }

    /// Guard: ending a waiting stop goes by the placed cancel's rules: its preview and confirm,
    /// the stop switch and the pause on both, and the confirm ends only what the preview named.
    #[test]
    fn ending_a_waiting_stop_keeps_the_cancel_rules() {
        // The whole file: an early `#[cfg(test)]` helper sits above the tool, so no split there.
        let code = include_str!("protective_orders.rs");
        let start = code.find("pub(crate) async fn cancel_protection(").unwrap();
        let body = &code[start
            ..code[start..]
                .find("\n/// Reads the placement record")
                .unwrap()
                + start];
        assert_eq!(body.matches("(auth.gates)()").count(), 1, "one gate");
        assert_eq!(
            body.matches("if let Err(r) = gate()").count(),
            2,
            "preview and confirm"
        );
        assert!(body.contains("EndCondition::KeyStopped") && body.contains("EndCondition::Paused"));
        // The missing key gives way only through `refusal_gives_way`, which asks the same rule.
        let stops = include_str!("perp_stops.rs");
        let gives_way = &stops[stops.find("pub(crate) fn refusal_gives_way(").unwrap()..];
        assert!(
            gives_way[..gives_way.find("\n}\n").unwrap()]
                .contains("waiting_end_rule(EndCondition::KeyNotRegistered")
        );
        let flat: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains(
                "let ending = if waiting_id.is_some() { waiting.clone() } else { vec![] };"
            )
        );
        assert!(body.contains("return output(refusal_json(&changed()));"));
        assert!(body.contains(".claim(expected_id"));
        assert_eq!(body.matches("refusal_gives_way(").count(), 2);
        // The switches are checked whether or not Orbit's key is there: the gate comes before the
        // placed ones are read in the preview, and before anything ends in the confirm.
        let preview_gate = body.find("if let Err(r) = gate()").unwrap();
        assert!(preview_gate < body.find("let placed = match &local").unwrap());
        let confirm_gate = body.rfind("if let Err(r) = gate()").unwrap();
        assert!(confirm_gate < body.find("end_waiting_on_request(").unwrap());
    }

    /// Each condition is decided in one place: a missing key gives way; the owner's stop and the
    /// pause refuse, and say the stop waits and what happens to it, before anyone resumes.
    #[test]
    fn the_owners_switches_still_refuse_ending_a_waiting_stop() {
        use crate::tools::perp_stops::{EndCondition, waiting_end_rule};
        assert!(waiting_end_rule(EndCondition::KeyNotRegistered, "BTC").is_ok());
        let stopped = waiting_end_rule(EndCondition::KeyStopped, "BTC").unwrap_err();
        assert_eq!(stopped.state, "stopped");
        assert!(stopped.sentence.contains("is waiting to be placed"));
        assert!(stopped.sentence.contains("resuming the key places it"));
        assert!(stopped.sentence.contains("Nothing was changed."));
        assert!(stopped.next.unwrap().contains("before anyone resumes"));
        let paused = waiting_end_rule(EndCondition::Paused, "BTC").unwrap_err();
        assert_eq!(paused.state, "paused");
        assert!(
            paused
                .sentence
                .contains("The pause doesn't stop Orbit placing it")
        );
        assert!(paused.sentence.contains("Nothing was changed."));
        for r in [&stopped.sentence, &paused.sentence] {
            assert!(!r.contains("placed nothing"), "{r}");
            assert!(!r.contains("Safe"), "{r}");
        }
    }

    /// Only a key Orbit can't sign with gives way, and only with waiting stops; a wrong chain, an
    /// unreadable key list and every other refusal refuse. With the key missing, the owner's
    /// switches still refuse (their rule is separate).
    #[test]
    fn only_a_key_orbit_cant_sign_with_gives_way() {
        use crate::tools::perp_stops::{EndCondition, refusal_gives_way, waiting_end_rule};
        assert!(refusal_gives_way("signer_not_registered", true));
        assert!(!refusal_gives_way("signer_not_registered", false));
        for state in [
            "wrong_chain",
            "busy",
            "stopped",
            "paused",
            "changed",
            "spent",
        ] {
            assert!(!refusal_gives_way(state, true), "{state}");
        }
        assert!(waiting_end_rule(EndCondition::KeyStopped, "BTC").is_err());
        assert!(waiting_end_rule(EndCondition::Paused, "BTC").is_err());
    }

    /// A pass that places the stop between the preview and the confirm wins: the confirm skips it
    /// and the intent stays as the pass left it. A set that changed binds to a different id.
    #[test]
    fn a_stop_placed_after_the_preview_is_skipped_and_a_new_set_changes_the_id() {
        use crate::tools::perp_stops::{
            end_waiting_on_request, intent_now, save_intent, waiting_cancel_hash, waiting_on_market,
        };
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let mut p = preview_of(price("38"), NOW);
        let safe = p.safe;
        let call = serde_json::json!({"kind": "harvest", "action": "a", "params": {}});
        p.entry_call_hash = call_hash(&call);
        save_pending(state, &call, &p).unwrap();
        let mut intent = confirm(state, safe, &call, "k1", NOW).unwrap().unwrap();
        let previewed = waiting_on_market(state, safe, &p.coin);
        let one = waiting_cancel_hash(safe, &p.coin, &previewed);
        // A second waiting stop on the market: a different set, a different id.
        let call2 = serde_json::json!({"kind": "harvest", "action": "b", "params": {}});
        let mut p2 = preview_of(price("37"), NOW + 1);
        p2.entry_call_hash = call_hash(&call2);
        p2.entry_cloid = format!("{:#034x}", 7u128);
        save_pending(state, &call2, &p2).unwrap();
        confirm(state, safe, &call2, "k2", NOW + 1)
            .unwrap()
            .unwrap();
        let two = waiting_cancel_hash(safe, &p.coin, &waiting_on_market(state, safe, &p.coin));
        assert_ne!(one, two);
        // The pass places the first one before the confirm.
        intent.state = "guarding".into();
        intent.stop_oid = Some(42);
        save_intent(state, &intent).unwrap();
        let ended = end_waiting_on_request(state, safe, &previewed, NOW + 2).unwrap();
        assert!(ended.is_empty());
        let kept = intent_now(state, safe, &intent.intent_id).unwrap();
        assert_eq!(kept.state, "guarding");
        assert_eq!(kept.stop_oid, Some(42));
    }
}

// ───────────── An earlier stop on the same market (#376, second candidate) ─────────────
mod earlier_stop_on_the_market {
    use super::*;
    use crate::tools::perp_stops::{
        EARLIER_STOP_GROWS, EARLIER_STOP_MAYBE, REFUSED_MAX_MS, Refusals, Step, YOURS_STAY,
        earlier_stop_on, note_refusal, others_cover, preview_words, resize_refused,
        resize_refused_next, resize_refused_sentence,
    };

    #[test]
    fn the_preview_says_what_happens_to_orbits_earlier_stop() {
        let words = |earlier| preview_words(&price("38"), true, true, "HYPE", false, earlier);
        let kept = words(Some(true));
        assert!(kept.contains(EARLIER_STOP_GROWS), "{kept}");
        assert!(!kept.contains("never changes or removes"), "{kept}");
        let none = words(Some(false));
        assert!(none.ends_with(YOURS_STAY), "{none}");
        assert!(!none.contains("earlier"), "{none}");
        let unknown = words(None);
        assert!(
            unknown.contains(YOURS_STAY) && unknown.contains(EARLIER_STOP_MAYBE),
            "{unknown}"
        );
        // A new position has no earlier stop to speak of.
        let fresh = preview_words(&price("38"), true, false, "HYPE", false, Some(true));
        assert!(fresh.ends_with(YOURS_STAY), "{fresh}");
    }

    #[test]
    fn prepare_finds_a_guarding_stop_on_the_same_market_and_side() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        assert_eq!(earlier_stop_on(state, safe(), "HYPE", true), Some(false));
        let call = json!({"kind": "manage_position", "mgmt_action": "x"});
        let mut p = preview_of(price("38"), NOW - 1_000);
        p.entry_call_hash = crate::tools::perp_stops::call_hash(&call);
        save_pending(state, &call, &p).unwrap();
        let mut intent = confirm(state, safe(), &call, "k1", NOW).unwrap().unwrap();
        // Waiting for its fill: no stop on the book yet.
        assert_eq!(earlier_stop_on(state, safe(), "HYPE", true), Some(false));
        intent.state = "guarding".into();
        save_intent(state, &intent).unwrap();
        assert_eq!(earlier_stop_on(state, safe(), "HYPE", true), Some(true));
        assert_eq!(
            earlier_stop_on(state, safe(), "HYPE", false),
            Some(false),
            "the other side"
        );
        assert_eq!(
            earlier_stop_on(state, safe(), "BTC", true),
            Some(false),
            "another market"
        );
    }

    #[test]
    fn a_guarding_stops_refused_resize_is_bounded_like_a_first_stop() {
        let mut i = intent_for(&preview_of(price("38"), NOW));
        i.state = "guarding".into();
        let first = NOW;
        let step = note_refusal(
            &mut i,
            Some(Some("no".into())),
            Step::Waiting("rejected"),
            first,
        );
        assert_eq!(step, Step::Waiting("rejected"));
        assert_eq!(i.resize_ended_ms, None);
        assert_eq!(resize_refused(&i), Some(false), "said while Orbit retries");
        let later = first + REFUSED_MAX_MS;
        let step = note_refusal(&mut i, Some(None), Step::Waiting("rejected"), later);
        assert_eq!(
            step,
            Step::Waiting("rejected"),
            "the stop on the book is never ended"
        );
        assert_eq!(i.resize_ended_ms, Some(later));
        assert_eq!(resize_refused(&i), Some(true), "said after the bound");
        // A first stop still ends as not placed, as before.
        let mut w = intent_for(&preview_of(price("38"), NOW));
        let _ = note_refusal(&mut w, Some(None), Step::Waiting("rejected"), first);
        assert_eq!(
            note_refusal(&mut w, Some(None), Step::Waiting("rejected"), later),
            Step::Stale("rejected")
        );
        assert_eq!(w.resize_ended_ms, None);
        let _ = Refusals {
            first_ms: 0,
            last_ms: 0,
            text: None,
        };
    }

    #[test]
    fn the_needs_you_line_and_next_for_a_refused_resize() {
        let retrying = resize_refused_sentence("HYPE", false, false);
        assert!(retrying.ends_with("Orbit keeps trying."), "{retrying}");
        let ended = resize_refused_sentence("HYPE", true, true);
        assert!(ended.contains("Orbit has stopped trying"), "{ended}");
        assert!(ended.ends_with("Your other stop-losses on this position aren't affected."));
        assert!(resize_refused_next(false).contains("don't place another stop-loss"));
        assert!(resize_refused_next(true).contains("protect_position"));
        assert!(!resize_refused_next(true).contains("don't place another"));
        // No other covering stop is claimed when none is recorded.
        let dir = tempfile::tempdir().unwrap();
        let me = intent_for(&preview_of(price("38"), NOW));
        assert!(!others_cover(dir.path(), safe(), &me, "HYPE", true));
    }

    /// Wired where it acts: the pass keeps the old stop once the resize ended, prepare asks
    /// whether an earlier stop is kept, Needs you and get_portfolio list the refused resize.
    #[test]
    fn the_earlier_stop_rules_are_wired() {
        let stops = include_str!("perp_stops.rs");
        assert!(stops.contains("if same || intent.resize_ended_ms.is_some() {"));
        let order = include_str!("perp_order.rs");
        assert!(order.contains("super::perp_stops::earlier_stop_on("));
        let needs = include_str!("../owner/needs_sources.rs");
        assert!(needs.contains("crate::tools::perp_stops::resize_refused(&intent)"));
        let reads = include_str!("read_tools.rs");
        assert!(reads.contains("super::perp_stops::resize_refused_rows("));
    }
}

/// Two stop-losses not placed on one market read apart: each item carries its order's time
/// (an older record without it, its end) for the page to format. One alone carries none.
#[test]
fn two_not_placed_stops_on_one_market_tell_themselves_apart() {
    use crate::tools::perp_stops::{NotPlaced, not_placed_title_at};
    let rec = |id: &str, ordered: Option<u64>, ended: u64| NotPlaced {
        intent_id: id.into(),
        coin: "BTC".into(),
        reason: "rejected".into(),
        ended_at_ms: ended,
        ordered_at_ms: ordered,
    };
    let a = rec("a", Some(1_766_264_700_000), 1_766_268_000_000);
    let b = rec("b", Some(1_766_268_300_000), 1_766_270_000_000);
    assert_eq!(not_placed_title_at(&a, 1), None);
    let (ta, tb) = (not_placed_title_at(&a, 2), not_placed_title_at(&b, 2));
    assert_ne!(ta, tb);
    assert_eq!(
        ta,
        Some(serde_json::json!({"kind": "ordered", "at_unix": 1_766_264_700u64}))
    );
    let old = rec("c", None, 1_766_268_000_000);
    assert_eq!(
        not_placed_title_at(&old, 2),
        Some(serde_json::json!({"kind": "ended", "at_unix": 1_766_268_000u64}))
    );
    // A record written before 0.1.19 still reads.
    let parsed: NotPlaced = serde_json::from_str(
        r#"{"intent_id":"x","coin":"ETH","reason":"rejected","ended_at_ms":5}"#,
    )
    .unwrap();
    assert_eq!(parsed.ordered_at_ms, None);
}

// ── A send given up without an answer, whose order arrives later ───────────────────────────────

// ── Orbit's own order that arrives after its send was given up ──────────────
