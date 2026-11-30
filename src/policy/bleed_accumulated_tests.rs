//! Losses under the strike threshold count toward it by size.
use super::*;

fn obs(ts: i64, loss: u64, allowed: u64) -> Observation {
    Observation {
        ts_unix: ts,
        ref_id: format!("tx-{ts}"),
        kind: "swap".into(),
        realized_loss_raw: U256::from(loss),
        max_allowed_loss_raw: U256::from(allowed),
    }
}

// Defaults: threshold 0.5, 3 strikes, multiple 20; cooldown 60 → window 1200 s.
// The strike rule tolerates 3 × 0.5 = 1.5 limits; so does the total.
const COOLDOWN: u64 = 60;

#[test]
fn a_burst_just_under_the_strike_threshold_trips() {
    // 48% of each action's limit: never a strike on its own.
    let three: Vec<_> = (0..3).map(|i| obs(190 + i, 48, 100)).collect();
    assert!(
        !evaluate(&three, 200, COOLDOWN, &CircuitBreaker::default(), None).is_tripped(),
        "1.44 limits is under the 1.5 the strike rule tolerates"
    );
    let four: Vec<_> = (0..4).map(|i| obs(190 + i, 48, 100)).collect();
    match evaluate(&four, 200, COOLDOWN, &CircuitBreaker::default(), None) {
        BleedState::Tripped { evidence } => {
            assert_eq!(evidence.trigger, "accumulated");
            assert_eq!(evidence.actions.len(), 4);
            assert_eq!(evidence.total_window_loss_raw, "192");
        }
        other => panic!("expected an accumulated trip, got {other:?}"),
    }
}

#[test]
fn only_the_window_and_declared_limits_count() {
    // The same four losses spread wider than the window never add up.
    let spread: Vec<_> = (0..4).map(|i| obs(i * 1_300, 48, 100)).collect();
    assert!(!evaluate(&spread, 4_000, COOLDOWN, &CircuitBreaker::default(), None).is_tripped());
    // An action with no declared allowance adds nothing.
    let unpriced: Vec<_> = (0..10).map(|i| obs(190 + i, 1_000, 0)).collect();
    assert!(!evaluate(&unpriced, 200, COOLDOWN, &CircuitBreaker::default(), None).is_tripped());
    // Profitable actions add nothing.
    let profits: Vec<_> = (0..10).map(|i| obs(190 + i, 0, 100)).collect();
    assert!(matches!(
        evaluate(&profits, 200, COOLDOWN, &CircuitBreaker::default(), None),
        BleedState::Ok
    ));
}

#[test]
fn the_budget_follows_the_breaker_parameters() {
    // A signed mandate's own breaker (Active preset): 0.7 × 5 = 3.5 limits.
    let active = CircuitBreaker {
        bleed_threshold: 0.7,
        max_bleeding_actions: 5,
        ..CircuitBreaker::default()
    };
    let seven: Vec<_> = (0..7).map(|i| obs(190 + i, 49, 100)).collect();
    assert!(!evaluate(&seven, 200, COOLDOWN, &active, None).is_tripped());
    let eight: Vec<_> = (0..8).map(|i| obs(190 + i, 49, 100)).collect();
    assert!(evaluate(&eight, 200, COOLDOWN, &active, None).is_tripped());
}

#[test]
fn strikes_and_the_absolute_limit_keep_their_own_evidence() {
    let strikes: Vec<_> = (0..3).map(|i| obs(190 + i, 60, 100)).collect();
    match evaluate(&strikes, 200, COOLDOWN, &CircuitBreaker::default(), None) {
        BleedState::Tripped { evidence } => assert_eq!(evidence.trigger, "strikes"),
        other => panic!("{other:?}"),
    }
    let small: Vec<_> = (0..6).map(|i| obs(190 + i, 30, 100)).collect();
    match evaluate(
        &small,
        200,
        COOLDOWN,
        &CircuitBreaker::default(),
        Some(U256::from(150u64)),
    ) {
        BleedState::Tripped { evidence } => assert_eq!(evidence.trigger, "cumulative"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_large_loss_counts_as_one_strike_not_more() {
    // Two actions far over their limit: two strikes' worth (1.0), not a trip;
    // the strike rule still needs its third.
    let two: Vec<_> = (0..2).map(|i| obs(190 + i, 1_000, 100)).collect();
    assert!(!evaluate(&two, 200, COOLDOWN, &CircuitBreaker::default(), None).is_tripped());
    // With two smaller losses beside them, the total reaches 1.5 limits.
    let mut mixed = two.clone();
    mixed.extend((2..4).map(|i| obs(190 + i, 30, 100)));
    match evaluate(&mixed, 200, COOLDOWN, &CircuitBreaker::default(), None) {
        BleedState::Tripped { evidence } => assert_eq!(evidence.trigger, "accumulated"),
        other => panic!("{other:?}"),
    }
}

/// Swaps just under the strike threshold, spaced at the shortest wait the user can
/// choose (30 s), add up over the breaker's strike window and trip it.
#[test]
fn sub_threshold_swaps_at_the_shortest_wait_trip() {
    let p = CircuitBreaker::default(); // 0.5, 3 strikes, multiple 20
    let wait = 30; // the shortest choice; the strike window is 20 × 30 s
    let swaps: Vec<_> = (0..3).map(|i| obs(1_000 + i * 30, 49, 100)).collect();
    assert!(
        !evaluate(&swaps, 1_100, wait, &p, None).is_tripped(),
        "1.47 limits is under the 1.5 the strike rule tolerates"
    );
    let swaps: Vec<_> = (0..4).map(|i| obs(1_000 + i * 30, 49, 100)).collect();
    match evaluate(&swaps, 1_100, wait, &p, None) {
        BleedState::Tripped { evidence } => {
            assert_eq!(evidence.trigger, "accumulated");
            assert_eq!(evidence.window_s, 600);
            assert_eq!(evidence.actions.len(), 4);
        }
        other => panic!("expected an accumulated trip, got {other:?}"),
    }
    // At the longest choice (30 minutes) the same holds.
    let slow: Vec<_> = (0..4).map(|i| obs(10_000 + i * 1_800, 49, 100)).collect();
    assert!(evaluate(&slow, 15_500, 1_800, &p, None).is_tripped());
}
