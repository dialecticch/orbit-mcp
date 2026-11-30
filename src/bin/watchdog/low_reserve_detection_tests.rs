// The guardian's gas never decides whether the watchdog looks for
// a trip. Included into `manage_measurement_tests` (it drives that module's
// harness); the mock's gas price is 1 gwei.

const MOCK_PRICE: u128 = 1_000_000_000;

/// Real losses that trip (10% on a 50 bps limit, three actions).
fn losing() -> [Step; 3] {
    [
        step(0, SIZE, 1_000),
        step(150, SIZE, 1_000),
        step(150, SIZE, 1_000),
    ]
}

/// Market moves only: nothing is lost at any transaction.
fn clean() -> [Step; 3] {
    [step(0, SIZE, 0), step(-150, -SIZE, 0), step(150, SIZE, 0)]
}

fn pauses(n: u64) -> U256 {
    orbit_mcp::setup::one_pause_wei(MOCK_PRICE) * U256::from(n)
}

/// Between one pause and the five-pause reserve the guardian is under its
/// reserve, as during a gas spike. Detection still runs and the pause is
/// sent: the reserve is a top-up advisory, never a reason to stop watching.
#[tokio::test]
async fn under_the_reserve_but_able_to_pause_a_trip_is_detected_and_paused() {
    for n in [1, 2, 4] {
        let balance = pauses(n);
        assert_eq!(
            orbit_mcp::setup::guardian_reserve(balance, MOCK_PRICE),
            orbit_mcp::setup::GasReserve::BelowReserve,
            "{n} pauses is under the reserve"
        );
        let h = harness(&losing(), false, None).await;
        *h.mock.guardian_balance.lock().unwrap() = Some(balance);
        let (result, saved) = h.poll().await;
        assert!(saved.pending_trip.is_some(), "{n} pauses: tripped");
        assert!(h.pause_attempted(), "{n} pauses: the pause was sent");
        let error = result.expect_err("a pause is reported until it is confirmed");
        assert!(!error.to_string().contains("gas reserve"), "{error}");
    }
}

/// The same guardian with nothing to trip on polls healthy, so its scope is
/// vouched for and protection reads as live during the spike.
#[tokio::test]
async fn under_the_reserve_but_able_to_pause_the_poll_is_healthy() {
    let h = harness(&clean(), false, None).await;
    *h.mock.guardian_balance.lock().unwrap() = Some(pauses(2));
    let (result, saved) = h.poll().await;
    result.expect("healthy: the guardian can pay for a pause");
    assert!(saved.pending_trip.is_none());
    assert!(!h.pause_attempted());
    assert_eq!(saved.cursor_block, h.head());
}

/// Below one pause the trip is still detected and latched (its evidence is
/// saved, so it cannot age out). The alert says why no pause went out and
/// what fixes it, every later unfunded poll keeps saying the trip is waiting
/// for gas, and the first funded poll pauses once.
#[tokio::test]
async fn below_one_pause_a_trip_is_latched_and_paused_once_funded() {
    let (hook_url, hook_bodies, hook_server) = webhook_sink().await;
    let mut h = harness(&losing(), false, None).await;
    h.cfg.webhook_url = Some(hook_url);
    *h.mock.guardian_balance.lock().unwrap() = Some(pauses(1) - U256::from(1u64));
    for poll in 1..=3 {
        let (result, saved) = h.poll().await;
        let text = result.expect_err("no pause can be paid for").to_string();
        assert!(
            text.contains("latched; waiting for guardian gas"),
            "poll {poll}: {text}"
        );
        assert!(
            text.contains("cannot pay for one pause"),
            "poll {poll}: {text}"
        );
        assert!(
            text.contains(&format!("one pause {} wei", pauses(1))),
            "poll {poll}: {text}"
        );
        assert!(
            saved.pending_trip.is_some(),
            "poll {poll}: the trip stays latched"
        );
        assert!(saved.pause_attempt.is_none(), "poll {poll}");
        assert!(
            !h.pause_attempted(),
            "poll {poll}: nothing is sent unfunded"
        );
    }
    // One alert for the trip, with the reason and the fix, never a bare
    // trip with no pause transaction.
    for _ in 0..50 {
        if !hook_bodies.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let bodies = hook_bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert_eq!(
        bodies[0]["pause_blocked"], "guardian_cannot_pay",
        "{}",
        bodies[0]
    );
    assert_eq!(
        bodies[0]["message"],
        "Protection found a problem and will pause as soon as the guardian has gas. Add gas to the guardian."
    );
    assert!(
        bodies[0]["detail"].as_str().unwrap().contains("balance"),
        "{}",
        bodies[0]
    );
    assert!(bodies[0].get("pause_tx").is_none(), "{}", bodies[0]);

    // Funded again: the latched trip is paused, with no new event needed.
    *h.mock.guardian_balance.lock().unwrap() = None;
    let (result, saved) = h.poll().await;
    assert!(result.is_err(), "a pause is reported until it is confirmed");
    assert!(saved.pending_trip.is_some());
    // The pause path ran exactly once (its nonce read is the mock's record
    // of a pause attempt; the state witness is served apart).
    let attempts = h
        .mock
        .methods
        .lock()
        .unwrap()
        .iter()
        .filter(|m| *m == "eth_getTransactionCount" || m.starts_with("eth_send"))
        .count();
    assert!(attempts >= 1, "the pause was attempted");
    assert!(
        h.mock
            .methods
            .lock()
            .unwrap()
            .iter()
            .filter(|m| *m == "eth_getTransactionCount")
            .count()
            == 1,
        "one pause, not one per latched poll"
    );
    hook_server.abort();
}

/// Below one pause with nothing to trip on: unhealthy, with the numbers, and
/// no trip invented.
#[tokio::test]
async fn below_one_pause_without_a_trip_is_unhealthy_with_the_numbers() {
    let h = harness(&clean(), false, None).await;
    *h.mock.guardian_balance.lock().unwrap() = Some(U256::ZERO);
    let (result, saved) = h.poll().await;
    let text = result.expect_err("cannot pay for a pause").to_string();
    assert!(text.contains("cannot pay for one pause"), "{text}");
    assert!(text.contains("balance 0 wei"), "{text}");
    assert!(!text.contains("latched"), "{text}");
    assert!(saved.pending_trip.is_none());
    assert!(!h.pause_attempted());
    // The cursor still keeps up.
    assert_eq!(saved.cursor_block, h.head());
}
