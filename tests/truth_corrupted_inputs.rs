//! One corrupted-input test per class, not sixty per-site tests.
//!
//! The rule under test (§2.5): **no boolean may be computed from data that
//! failed to parse. Unknown renders as unknown, everywhere.**
//!
//! Each case feeds a surface something it cannot read and asserts the answer is
//! honest — never a number, never a benign `false`, never an empty reason list.
//! The final case is the one that matters most: **an exit still works under
//! every one of these conditions** (invariant 2, the fund-trap asymmetry).

use orbit_mcp::truth::{ExposureDirection, Tri, nav_unknown_denial};

// ── Class 1: the circuit breaker's observation rows ─────────────────────────

#[cfg(feature = "write")]
mod breaker {
    use std::sync::Mutex;

    use orbit_mcp::{
        indexer::{BleedObsRow, IndexerStore},
        pipeline::breaker,
        policy::bleed::CircuitBreaker,
    };

    fn obs(machine: &str, ts: i64, ref_id: &str, loss: &str, allowed: &str) -> BleedObsRow {
        BleedObsRow {
            machine: machine.into(),
            ts_unix: ts,
            ref_id: ref_id.into(),
            kind: "swap".into(),
            realized_loss_raw: loss.into(),
            max_allowed_loss_raw: allowed.into(),
            detail_json: "{}".into(),
        }
    }

    fn params() -> CircuitBreaker {
        CircuitBreaker {
            bleed_threshold: 0.5,
            window_cooldown_multiple: 20,
            max_bleeding_actions: 2,
            max_window_loss_bps_of_nav: 100,
            retrip_escalation_window_s: 3600,
        }
    }

    /// An unparseable `realized_loss_raw` is reported as an unreadable row, never as a zero-loss
    /// observation the breaker cannot trip on.
    #[test]
    fn an_unreadable_loss_row_is_never_a_zero_loss_observation() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        let now = 1_700_000_000i64;
        {
            let g = store.lock().unwrap();
            // Corrupt: not a number at all.
            g.insert_bleed_observation(&obs("m", now - 10, "ref-corrupt", "not-a-number", "1000"))
                .unwrap();
            // Clean row alongside, so the set is partially readable.
            g.insert_bleed_observation(&obs("m", now - 5, "ref-ok", "1", "1000"))
                .unwrap();
        }

        let st = breaker::current_status(&store, "m", &params(), 60, None, now).unwrap();

        assert!(
            st.is_degraded(),
            "a corrupt observation row must be reported, not silently dropped to zero"
        );
        assert_eq!(st.unreadable_observations.len(), 1);
        let why = &st.unreadable_observations[0];
        assert!(
            why.contains("ref-corrupt") && why.contains("not-a-number"),
            "the reason must name the row and the offending value: {why}"
        );
        assert!(
            !why.trim().is_empty(),
            "an unknown with no reason is unactionable"
        );
    }

    /// A window that evaluates clean over an incomplete set must hold a genuine trip and escalate
    /// to the owner, not auto-clear it.
    #[test]
    fn a_trip_is_never_auto_cleared_on_an_unreadable_window() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        let now = 1_700_000_000i64;
        {
            let g = store.lock().unwrap();
            g.insert_breaker_trip("m", now - 100, "3 bleeding actions", "{}", false)
                .unwrap();
            // The only rows in the window are unreadable, so `evaluate` sees an
            // empty set and would call the window clean.
            g.insert_bleed_observation(&obs("m", now - 10, "ref-x", "»corrupt«", "1000"))
                .unwrap();
        }

        let st = breaker::current_status(&store, "m", &params(), 60, None, now).unwrap();

        assert!(
            st.state.is_tripped(),
            "the trip must be HELD: clearing it on an unreadable window is the rail disarming \
             itself"
        );
        assert!(
            st.owner_reset_required,
            "an unreadable window hands the reset to the owner rather than doing it silently"
        );
        assert!(st.is_degraded(), "and says why");
    }

    /// A fully readable, genuinely clean window still auto-resets; the breaker is not sticky.
    #[test]
    fn a_readable_clean_window_still_auto_resets() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        let now = 1_700_000_000i64;
        {
            let g = store.lock().unwrap();
            g.insert_breaker_trip("m", now - 100, "3 bleeding actions", "{}", false)
                .unwrap();
            g.insert_bleed_observation(&obs("m", now - 10, "ref-ok", "1", "1000"))
                .unwrap();
        }

        let st = breaker::current_status(&store, "m", &params(), 60, None, now).unwrap();

        assert!(!st.is_degraded(), "nothing was unreadable here");
        assert!(
            !st.state.is_tripped(),
            "a clean, fully readable window must still clear automatically"
        );
        assert!(!st.owner_reset_required);
    }

    /// Corrupt trip evidence must not render as a clean-looking `"strikes"` trigger with 0 actions
    /// and 0 total loss.
    #[test]
    fn corrupt_trip_evidence_does_not_render_as_a_clean_verdict() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        let now = 1_700_000_000i64;
        {
            let g = store.lock().unwrap();
            // Escalated + uncleared ⇒ takes the `tripped_from_row` path.
            g.insert_breaker_trip("m", now - 100, "cumulative loss", "{not json", true)
                .unwrap();
        }

        let st = breaker::current_status(&store, "m", &params(), 60, None, now).unwrap();

        let orbit_mcp::policy::bleed::BleedState::Tripped { evidence } = &st.state else {
            panic!("an uncleared escalated trip must still read as tripped: {st:?}");
        };
        assert_eq!(
            evidence.trigger, "evidence_unreadable",
            "corrupt evidence must not masquerade as a `strikes` verdict"
        );
        assert_ne!(
            evidence.total_window_loss_raw, "0",
            "an unreadable total must never render as a confident zero"
        );
        assert!(
            evidence.reason.contains("could not be read"),
            "the reason must say the evidence was lost: {}",
            evidence.reason
        );
    }
}

// ── Class 2: the NAV-unknown policy binding ─────────────────────────────────

/// §2.5's binding and invariant 2, stated as a test so it cannot be quietly
/// reversed: unknown NAV denies increases and **permits exits**.
#[test]
fn nav_unknown_denies_increases_but_never_exits() {
    let nav: Tri<u64> = Tri::unknown("feed row for USDC failed to parse");

    let denial = nav_unknown_denial(&nav, ExposureDirection::Increase);
    assert!(
        denial.is_some(),
        "an increase must be denied when NAV cannot be measured"
    );
    assert!(
        denial.unwrap().contains("failed to parse"),
        "and the denial must carry WHY, not just that it was denied"
    );

    for dir in [ExposureDirection::Decrease, ExposureDirection::Neutral] {
        assert!(
            nav_unknown_denial(&nav, dir).is_none(),
            "an EXIT must never be blocked by a data defect — this is the single most \
             load-bearing property of the design ({dir:?})"
        );
    }
}

// ── Class 3: the status contract ────────────────────────────────────────────

/// `ready: false` with an empty reason list is unactionable: a report can never be both not-ready
/// and silent about why.
#[test]
fn a_status_report_is_never_not_ready_and_reasonless() {
    use orbit_mcp::truth::{Overall, StatusBuilder};

    // Nothing set at all — the degenerate case.
    let s = StatusBuilder::new().build();
    assert_ne!(
        s.overall,
        Overall::Ready,
        "an unpopulated report must not claim readiness"
    );
    let reasons = s.blocking.len() + s.degraded.len() + s.unknown.len();
    assert!(
        reasons > 0 || s.can_execute.is_unknown(),
        "a non-ready report must carry at least one reason: {s:?}"
    );
    assert!(
        !s.can_execute.why().unwrap_or_default().is_empty(),
        "and the reason must be non-empty"
    );
}

/// Every unknown fact carries a reason. Enforced structurally by
/// `UnknownFact`, asserted here so the shape cannot regress to a bare string.
#[test]
fn unknown_facts_always_carry_a_reason() {
    use orbit_mcp::truth::{StatusBuilder, UnknownFact};

    let s = StatusBuilder::new()
        .can_read(Tri::Known(true))
        .can_simulate(Tri::Known(true))
        .can_execute(Tri::Known(true))
        .owner_confirmation_available(Tri::Known(true))
        .unknown(UnknownFact::new("nav", "position 3 could not be valued"))
        .build();

    assert_eq!(s.unknown.len(), 1);
    assert!(!s.unknown[0].why_unknown.trim().is_empty());
    assert!(!s.unknown[0].what.trim().is_empty());
}
