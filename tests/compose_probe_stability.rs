#![cfg(feature = "write")]
//! The compose probe reports the true reason it refused. Write-build only: the
//! probe drives anvil with the write build's gas machinery.
//!
//! Covers the logic that makes repeated probe runs agree: the classifier that
//! separates infrastructure failures from position defects, and the reduction
//! rule over repeated attempts. The full stability run needs a fork and lives in
//! `e2e_compose.rs` behind `--ignored`.

use orbit_mcp::compose::fork_test::{
    BlockedRefusal, PROBE_ATTEMPTS, PositionTest, PreflightEvidence, STATUS_INSTABILITY,
    blocked_refusal, classify_revert, is_harness_instability,
};

/// The classifier: the `send_as` infrastructure-failure string is the documented
/// `sim_fallback` signature and must not read as a blocked position.
#[test]
fn mined_revert_with_passing_eth_call_is_instability_not_a_block() {
    let signature = "opens but CLOSE reverts on the fork: reverted when mined but succeeds as \
                     eth_call";
    assert!(
        is_harness_instability(signature),
        "the documented sim_fallback signature must classify as infrastructure, never as a \
         defect of the position"
    );

    // A genuine revert must still block.
    let genuine = "OPEN (deposit) reverts on the fork: [max_value_loss_exceeded] the module's \
                   configured loss cap rejected this";
    assert!(
        !is_harness_instability(genuine),
        "a decoded on-chain revert reason is a real finding and must keep blocking"
    );
    assert_eq!(classify_revert(true), "blocked");
    assert_eq!(classify_revert(false), "warn");
}

/// `harness_instability` is not a verdict about the position, so nothing that
/// consumes verdicts may count it as one.
#[test]
fn instability_is_not_a_position_verdict() {
    let unstable = PositionTest::new(
        "aave-usdc",
        STATUS_INSTABILITY,
        "probes disagreed across attempts".into(),
    );
    assert!(
        !unstable.is_position_verdict(),
        "instability describes the harness, not the position"
    );

    let unverified = PositionTest::new("x", "unverified", "could not test".into());
    assert!(
        !unverified.is_position_verdict(),
        "`could not test` is not a finding either"
    );

    for real in ["blocked", "warn", "operable"] {
        let t = PositionTest::new("x", real, "reproduced".into());
        assert!(
            t.is_position_verdict(),
            "{real} IS a verdict about the position"
        );
    }
}

/// An override may never wave through a position that cannot be exited.
/// Authorizing an entry you cannot reverse is the fund trap the whole design is
/// most opposed to.
#[test]
fn a_failed_exit_leg_is_marked_and_never_overridable() {
    let close_failed = PositionTest::new(
        "morpho-weth",
        "blocked",
        "opens but CLOSE reverts on the fork".into(),
    )
    .exit_leg();
    assert!(
        close_failed.exit_leg_failed,
        "a failed CLOSE must be marked so accept_inoperable cannot cover it"
    );

    let open_failed = PositionTest::new(
        "morpho-weth",
        "blocked",
        "OPEN (deposit) reverts on the fork".into(),
    );
    assert!(
        !open_failed.exit_leg_failed,
        "a position that will not OPEN is the case the override legitimately exists for"
    );
}

/// A position that can be entered but not exited refuses the composition
/// whatever `accept_inoperable` says; the flag covers only positions that do
/// not open.
#[test]
fn a_position_that_cannot_be_exited_is_refused_with_and_without_the_flag() {
    let cannot_open = || PositionTest::new("opens-not", "blocked", "OPEN reverts".into());
    let cannot_exit =
        || PositionTest::new("exits-not", "blocked", "CLOSE reverts".into()).exit_leg();
    let works = || PositionTest::new("works", "operable", "opens and closes".into());

    let tests = [works(), cannot_open(), cannot_exit()];
    for accept_inoperable in [false, true] {
        match blocked_refusal(&tests, accept_inoperable) {
            Some(BlockedRefusal::CannotExit(trapped)) => {
                let ids: Vec<&str> = trapped.iter().map(|t| t.position_id.as_str()).collect();
                assert_eq!(ids, ["exits-not"], "accept_inoperable={accept_inoperable}");
            }
            other => panic!("accept_inoperable={accept_inoperable}: {other:?}"),
        }
    }

    let tests = [works(), cannot_open()];
    match blocked_refusal(&tests, false) {
        Some(BlockedRefusal::Inoperable(blocked)) => {
            assert_eq!(blocked.len(), 1);
            assert_eq!(blocked[0].position_id, "opens-not");
        }
        other => panic!("{other:?}"),
    }
    assert!(blocked_refusal(&tests, true).is_none());
    assert!(blocked_refusal(&[works()], false).is_none());
}

/// Evidence is captured on every refusal, so a refusal can be investigated and
/// not only overridden.
#[test]
fn a_refusal_carries_its_evidence() {
    let ev = PreflightEvidence {
        tx_hash: Some("0xabc".into()),
        gas_limit: Some(1_200_000),
        gas_used: Some(1_199_998),
        block: Some(23_000_000),
        snapshot_id: Some("0x1".into()),
        receipt_status: Some(false),
        revert_data: Some("[max_value_loss_exceeded] …".into()),
        eth_call_replay: Some("reverted (agrees with the mined tx)".into()),
        attempts: vec!["attempt 1: reverted".into(), "attempt 2: reverted".into()],
        failing_frame: None,
    };
    let t = PositionTest::new("aave-usdc", "blocked", "reverts".into()).with_evidence(ev);

    let j = serde_json::to_value(&t).unwrap();
    for field in [
        "tx_hash",
        "gas_limit",
        "gas_used",
        "block",
        "snapshot_id",
        "receipt_status",
        "revert_data",
        "eth_call_replay",
    ] {
        assert!(
            !j["evidence"][field].is_null(),
            "a blocked position must carry `{field}` — the refusal has to be investigable, \
             not just overridable: {j}"
        );
    }
    assert!(
        j["evidence"]["attempts"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
        "the per-attempt trail is what shows a disagreement to a human: {j}"
    );
}

/// The retry count is load-bearing: with fewer than 3 attempts a disagreement
/// has no majority, and the reduction rule below could not distinguish
/// "always fails" from "sometimes fails".
// Pins the constant itself against an edit dropping it below the smallest count
// that can form a majority.
#[allow(clippy::assertions_on_constants)]
#[test]
fn probe_attempts_can_distinguish_flaky_from_broken() {
    assert!(
        PROBE_ATTEMPTS >= 3,
        "two attempts cannot separate a flaky probe from a broken position"
    );
}

/// An `operable` result never carries evidence of failure, and a
/// non-operable one always explains itself. Guards the shape the compose
/// artifact and the health surfaces both read.
#[test]
fn operable_results_are_clean_and_failures_are_explained() {
    let ok = PositionTest::new("x", "operable", "open + close both succeed".into());
    let j = serde_json::to_value(&ok).unwrap();
    assert!(
        j.get("evidence").is_none(),
        "a passing probe should not carry failure evidence: {j}"
    );
    assert!(
        j.get("exit_leg_failed").is_none(),
        "and must not claim a failed exit leg: {j}"
    );
    assert!(
        !ok.detail.trim().is_empty(),
        "every result explains itself, including the passing one"
    );
}
