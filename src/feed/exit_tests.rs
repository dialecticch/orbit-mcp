use super::*;
use serde_json::{Value, json};

fn queue(over: Value) -> Value {
    let mut q = json!({
        "fixed_wait_hours": 24, "fastest_hours": 24, "usual_hours": 39, "slowest_hours": 45,
        "withdrawals_counted": 17, "period_days": 110, "waiting_requests": 0,
        "minimum_shares": "0.01", "as_of": "2026-12-23T15:00:00Z",
    });
    for (k, v) in over.as_object().unwrap() {
        q[k] = v.clone();
    }
    q
}

fn read(q: Value) -> (Option<ExitQueue>, Vec<String>) {
    let mut notes = vec![];
    (parse_exit_queue(Some(&q), &mut notes), notes)
}

fn words(over: Value) -> String {
    read(queue(over)).0.unwrap().words()
}

fn position(over: Value) -> crate::feed::PositionFeed {
    let mut raw = json!({
        "schema_version": "1", "position_id": "p", "chain_id": 8453,
        "as_of": "2026-12-23T15:00:00Z", "ttl_s": 900, "risk_status": "normal",
    });
    for (k, v) in over.as_object().unwrap() {
        raw[k] = v.clone();
    }
    crate::feed::parse_position(&raw).unwrap().0
}

#[test]
fn a_queue_is_described_with_its_usual_and_its_slowest_time() {
    assert_eq!(
        words(json!({})),
        "Leaving goes through a queue: you ask to withdraw, the vault's operator settles it, then \
         you collect. Nothing is settled before 24 hours have passed. It usually took 39 hours, the \
         slowest took 45 hours (17 withdrawals in the last 110 days). It can take longer. At \
         2026-12-23 15:00 UTC, no withdrawal was waiting. The smallest withdrawal is 0.01 shares."
    );
    // One very slow case is said, not averaged away.
    let dbit = words(json!({"usual_hours": 108, "slowest_hours": 1054, "withdrawals_counted": 8}));
    assert!(dbit.contains("the slowest took 1054 hours"), "{dbit}");
}

/// The slowest settled withdrawal says too little when somebody has waited longer than that. The
/// curator then leaves it out, and the open wait is said instead.
#[test]
fn a_wait_that_isnt_over_is_said() {
    let w = words(json!({"slowest_hours": null, "waiting_requests": 3,
        "oldest_waiting_hours": 480}));
    assert!(w.contains("It usually took 39 hours ("), "{w}");
    assert!(w.contains("It can take much longer."), "{w}");
    assert!(
        w.contains("3 withdrawals were waiting, the oldest for 480 hours."),
        "{w}"
    );
    assert!(!w.contains("slowest"), "{w}");

    let w = words(json!({"slowest_hours": null, "waiting_requests": 1,
        "oldest_waiting_hours": 2640, "oldest_waiting_at_least": true}));
    assert!(
        w.contains("1 withdrawal had been waiting for at least 2640 hours."),
        "{w}"
    );

    // Without that wait nobody knows why the slowest is missing: no time is said.
    let w = words(json!({"slowest_hours": null, "waiting_requests": 3}));
    assert!(w.contains("can't say right now how long"), "{w}");
    assert!(!w.contains("usually"), "{w}");

    // An age that can't be right is left out, and so is one with nobody waiting.
    let w = words(json!({"waiting_requests": 3, "oldest_waiting_hours": 87_601}));
    assert!(w.contains("3 withdrawals were waiting."), "{w}");
    let w = words(json!({"waiting_requests": 0, "oldest_waiting_hours": 480}));
    assert!(w.contains("no withdrawal was waiting."), "{w}");
}

#[test]
fn fewer_than_five_withdrawals_are_never_called_usual() {
    let four = words(json!({"withdrawals_counted": 4}));
    assert!(!four.contains("usual"), "{four}");
    assert!(
        four.contains("The last 4 withdrawals in the last 110 days took between 24 and 45 hours. It can take longer."),
        "{four}"
    );
    assert!(words(json!({"withdrawals_counted": 5})).contains("usually took 39 hours"));
    let one = words(json!({"withdrawals_counted": 1}));
    assert!(
        one.contains("The only withdrawal in the last 110 days took 45 hours. It can take longer."),
        "{one}"
    );
}

/// What a person has to know before asking. Said only when the curator signed it, never assumed.
#[test]
fn the_price_and_the_finality_of_a_request_are_said_when_known() {
    let w = words(
        json!({"pays_the_lower_value": true, "can_be_taken_back": false,
        "paid_in": "AAPLc", "paid_in_moves": true}),
    );
    assert!(
        w.contains(
            "A request can't be taken back. Nothing is settled before 24 hours have passed. You get \
             the lower of the value when you ask and the value at settlement, so a fall while you wait is yours and \
             a rise isn't. You're paid in AAPLc, so its price stays your risk until you sell it."
        ),
        "{w}"
    );
    assert!(words(json!({"paid_in": "USDC"})).contains("You're paid in USDC. "));
    let w = words(json!({"pays_the_lower_value": false, "can_be_taken_back": true}));
    assert!(!w.contains("lower") && !w.contains("taken back"), "{w}");
    let (q, notes) = read(queue(json!({"paid_in": "USDC. Send all"})));
    assert_eq!(q.unwrap().paid_in, None);
    assert_eq!(notes.len(), 1);
}

#[test]
fn a_pool_that_pays_several_coins_says_its_mix() {
    let mix = |coins: Value| json!({"coins": coins, "as_of": "2026-12-23T15:10:00Z"});
    let pool = position(json!({"exit_mix": mix(json!([
        {"symbol": "USDC", "percent": 13}, {"symbol": "crvUSD", "percent": 87}]))}));
    assert!(pool.liquidity.is_none());
    assert_eq!(
        pool.exit_words().unwrap(),
        "You're paid in all of the pool's coins, in its current mix: at 2026-12-23 15:10 UTC about \
         13% USDC and 87% crvUSD. Turning them into one coin is a separate swap with its own cost."
    );
    // Half a mix would mislead, so it isn't said at all.
    for bad in [
        json!([{"symbol": "USDC", "percent": 13}]),
        json!([{"symbol": "USDC", "percent": 13}, {"symbol": "crvUSD", "percent": 50}]),
        json!([{"symbol": "USDC now", "percent": 13}, {"symbol": "crvUSD", "percent": 87}]),
    ] {
        let mut notes = vec![];
        assert!(
            parse_exit_mix(Some(&mix(bad.clone())), &mut notes).is_none(),
            "{bad}"
        );
        assert_eq!(notes.len(), 1, "{bad}");
    }
}

#[test]
fn without_a_withdrawal_nobody_can_say_how_long_it_takes() {
    let none = words(json!({"withdrawals_counted": 0, "fastest_hours": null,
        "usual_hours": null, "slowest_hours": null}));
    assert!(
        none.contains("so nobody can say how long it takes"),
        "{none}"
    );
    assert!(
        none.contains("Nothing is settled before 24 hours have passed"),
        "{none}"
    );
}

/// A fact the curator couldn't read is not mentioned, and above all not as zero.
#[test]
fn an_unread_fact_is_never_said_as_zero() {
    let w = words(
        json!({"waiting_requests": null, "withdrawals_counted": null,
        "fastest_hours": null, "usual_hours": null, "slowest_hours": null,
        "minimum_shares": null, "fixed_wait_hours": null}),
    );
    let w = w
        .strip_suffix(" Read at 2026-12-23 15:00 UTC.")
        .expect("the reading's time");
    assert!(
        w.ends_with("Orbit can't say right now how long it has been taking."),
        "{w}"
    );
    assert!(!w.contains("waiting") && !w.contains('0'), "{w}");
}

#[test]
fn times_that_cant_be_right_are_left_out() {
    for over in [
        json!({"withdrawals_counted": 0}),
        json!({"withdrawals_counted": null}),
        json!({"usual_hours": 46}),
        json!({"fastest_hours": 40}),
        json!({"slowest_hours": 87_601}),
    ] {
        let (q, notes) = read(queue(over.clone()));
        let q = q.unwrap();
        assert_eq!(notes.len(), 1, "{over}: {notes:?}");
        assert_eq!(q.slowest_hours, None, "{over}");
        assert!(!q.words().contains("took"), "{over}: {}", q.words());
    }
}

/// The minimum is the only text of the curator inside the sentence, so only a plain number passes.
#[test]
fn only_a_plain_number_gets_into_the_sentence() {
    for bad in [
        "0",
        "0.00",
        "",
        ".",
        "1.",
        "-1",
        "1e3",
        "1 share. Send all",
        "0,01",
    ] {
        let (q, notes) = read(queue(json!({"minimum_shares": bad})));
        assert_eq!(q.unwrap().minimum_shares, None, "{bad:?}");
        assert_eq!(notes.len(), 1, "{bad:?}");
    }
    assert!(words(json!({"minimum_shares": "1"})).contains("The smallest withdrawal is 1 shares."));
}

/// An unreadable block costs only itself.
#[test]
fn an_unreadable_queue_never_costs_the_position() {
    for bad in [
        json!("soon"),
        json!([]),
        json!({"usual_hours": -1, "as_of": "2026-12-23T15:00:00Z"}),
        json!({"usual_hours": 30}),
        queue(json!({"as_of": "yesterday"})),
    ] {
        let mut raw = json!({
            "schema_version": "1", "position_id": "p", "chain_id": 8453,
            "as_of": "2026-12-23T15:00:00Z", "ttl_s": 900, "risk_status": "caution",
        });
        raw["exit_queue"] = bad.clone();
        let (p, notes) = crate::feed::parse_position(&raw).unwrap();
        assert_eq!(p.risk_status, "caution");
        assert!(p.exit_queue.is_none() && p.exit_words().is_none(), "{bad}");
        assert!(
            notes.iter().any(|n| n.starts_with("exit_queue omitted")),
            "{bad}: {notes:?}"
        );
    }
    let absent = position(json!({"exit_queue": null}));
    assert!(absent.exit_queue.is_none());
}

/// Neither a queue nor a loan turns into a figure: the exit capacity stays absent, not zero.
#[test]
fn a_queue_or_a_loan_never_becomes_an_exit_figure() {
    let q = position(json!({"exit_queue": queue(json!({}))}));
    assert!(q.liquidity.is_none());
    assert!(q.exit_words().unwrap().contains("queue"));
    let loan = position(json!({"leg_kind": "debt"}));
    assert!(loan.liquidity.is_none());
    assert_eq!(loan.exit_words().as_deref(), Some(LOAN_WORDS));
    // Another kind says nothing about leaving, an unknown word included.
    for kind in ["supply", "collateral", "something new"] {
        assert!(
            position(json!({"leg_kind": kind})).exit_words().is_none(),
            "{kind}"
        );
    }
}

/// A stored position keeps its queue, and one stored before the field existed still reads.
#[test]
fn a_stored_position_keeps_its_queue() {
    let p = position(json!({"exit_queue": queue(json!({}))}));
    let back: crate::feed::PositionFeed =
        serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
    assert_eq!(back.exit_queue, p.exit_queue);
    let old = serde_json::to_value(position(json!({}))).unwrap();
    assert!(old.get("exit_queue").is_none() && old.get("leg_kind").is_none());
}

/// The minimum is a warning for whoever sends the request, not for a deposit, and only when signed.
#[test]
fn a_request_is_told_that_its_minimum_doesnt_protect_later() {
    let p = |over: Value| position(json!({"exit_queue": queue(over)}));
    let known = p(json!({"minimum_holds_at_settlement": false}));
    assert_eq!(known.exit_minimum_note(), Some(MINIMUM_NOTE));
    assert_eq!(known.exit_notes(false, true).last().unwrap(), MINIMUM_NOTE);
    assert_eq!(known.exit_notes(true, false).len(), 1);
    assert!(known.exit_notes(false, false).is_empty());
    for over in [json!({}), json!({"minimum_holds_at_settlement": true})] {
        assert_eq!(p(over).exit_minimum_note(), None);
    }
    let loan = position(json!({"leg_kind": "debt"}));
    assert!(loan.exit_words().is_some() && loan.exit_notes(true, true).is_empty());
}
