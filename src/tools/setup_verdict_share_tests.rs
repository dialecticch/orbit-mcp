//! A `verify_setup` verdict made in one Orbit process reaches the
//! onboarding status of another on the same machine (the CLI and the running
//! gateway), survives a restart, and never speaks for another Safe or root.
//!
//! Two `Service`s on one state dir stand in for two processes: they share
//! nothing but the files.

use super::*;
use crate::tools::tests::{offline_service, offline_service_with};
use crate::truth::Tri;

async fn run_verify(svc: &Service) {
    svc.verify_setup(Parameters(VerifySetupArgs {
        machine: Some("demo".into()),
    }))
    .await
    .unwrap();
}

fn stored(dir: &std::path::Path) -> crate::setup::verdict_store::Stored {
    crate::setup::verdict_store::read(dir, "demo").expect("verify_setup stored its verdict")
}

#[tokio::test]
async fn a_verdict_made_in_another_process_reaches_this_ones_status() {
    let dir = tempfile::tempdir().unwrap();
    // A: the running Orbit. B: a one-shot CLI call on the same machine.
    let acting = offline_service(dir.path()).await;
    let cli = offline_service(dir.path()).await;
    assert!(matches!(
        acting.carried_setup_verdict("demo").as_tri(),
        Tri::Unknown(_)
    ));
    let before = acting.onboarding_status_for("demo").await;
    assert!(before.readiness_note.is_some(), "{before:?}");

    run_verify(&cli).await;
    let expected = stored(dir.path()).ready;

    // A never ran verify_setup itself, and still carries B's verdict.
    assert!(acting.inner.setup_verdicts.lock().unwrap().is_empty());
    assert_eq!(
        acting.carried_setup_verdict("demo").as_tri(),
        &Tri::Known(expected)
    );
    let after = acting.onboarding_status_for("demo").await;
    assert!(
        after.readiness_note.is_none(),
        "the full check has been done, in another process: {after:?}"
    );
}

#[tokio::test]
async fn a_restart_keeps_the_last_verdict() {
    let dir = tempfile::tempdir().unwrap();
    let expected = {
        let svc = offline_service(dir.path()).await;
        run_verify(&svc).await;
        stored(dir.path()).ready
    };
    let restarted = offline_service(dir.path()).await;
    assert_eq!(
        restarted.carried_setup_verdict("demo").as_tri(),
        &Tri::Known(expected)
    );
}

#[tokio::test]
async fn a_stale_shared_verdict_is_not_spoken_for() {
    let dir = tempfile::tempdir().unwrap();
    let cli = offline_service(dir.path()).await;
    run_verify(&cli).await;
    let mut s = stored(dir.path());
    s.at_unix = chrono::Utc::now().timestamp() - crate::setup::VERDICT_TTL_S - 1;
    crate::setup::verdict_store::write(dir.path(), &s).unwrap();
    let acting = offline_service(dir.path()).await;
    let Tri::Unknown(why) = acting.carried_setup_verdict("demo").as_tri().clone() else {
        panic!("an expired verdict must not be carried");
    };
    assert!(why.contains("old"), "{why}");
    // And a verdict dated in the future (a clock that moved) is not either.
    s.at_unix = chrono::Utc::now().timestamp() + 600;
    crate::setup::verdict_store::write(dir.path(), &s).unwrap();
    assert!(matches!(
        acting.carried_setup_verdict("demo").as_tri(),
        Tri::Unknown(_)
    ));
}

#[tokio::test]
async fn a_verdict_for_another_safe_or_root_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let cli = offline_service(dir.path()).await;
    run_verify(&cli).await;
    let real = stored(dir.path());

    // The same Safe name, now configured for another Safe.
    let moved = offline_service_with(dir.path(), |s| {
        s.machines.get_mut("demo").unwrap().safe = alloy::primitives::Address::repeat_byte(0x42);
    })
    .await;
    assert!(matches!(
        moved.carried_setup_verdict("demo").as_tri(),
        Tri::Unknown(_)
    ));

    // A record for another root (a root composed since) is ignored too.
    let mut other_root = real.clone();
    other_root.scope.root = alloy::primitives::B256::repeat_byte(0x42);
    other_root.at_unix = chrono::Utc::now().timestamp();
    crate::setup::verdict_store::write(dir.path(), &other_root).unwrap();
    let acting = offline_service(dir.path()).await;
    assert!(matches!(
        acting.carried_setup_verdict("demo").as_tri(),
        Tri::Unknown(_)
    ));
    assert!(acting.feed_route_findings("demo").is_empty());
}

#[tokio::test]
async fn the_freshest_verdict_wins_across_processes() {
    let dir = tempfile::tempdir().unwrap();
    let cli = offline_service(dir.path()).await;
    run_verify(&cli).await;
    let mut s = stored(dir.path());
    let now = chrono::Utc::now().timestamp();
    let acting = offline_service(dir.path()).await;
    // This process's own verdict is older than the shared one: the shared
    // one is carried, with its blockers.
    acting.inner.setup_verdicts.lock().unwrap().insert(
        "demo".into(),
        crate::setup::Verdict {
            ready: true,
            at_unix: now - 100,
            unsatisfied: vec![],
            third_party: vec![],
        },
    );
    s.ready = false;
    s.at_unix = now;
    s.third_party = vec![(
        "identity_ok: module_exists — this Safe has no module yet".into(),
        "makina".into(),
        Some("ask Makina governance".into()),
    )];
    crate::setup::verdict_store::write(dir.path(), &s).unwrap();
    assert_eq!(
        acting.carried_setup_verdict("demo").as_tri(),
        &Tri::Known(false)
    );
    let st = acting.onboarding_status_for("demo").await;
    assert_eq!(st.disposition, "blocked_on_third_party", "{st:?}");

    // The other way round: this process's newer verdict wins.
    s.ready = false;
    s.at_unix = now - 200;
    crate::setup::verdict_store::write(dir.path(), &s).unwrap();
    assert_eq!(
        acting.carried_setup_verdict("demo").as_tri(),
        &Tri::Known(true)
    );
}

/// A shared record dated in the future (another process
/// with a skewed clock) never hides this process's own fresh verdict.
#[tokio::test]
async fn a_future_dated_shared_verdict_never_hides_a_fresh_own_one() {
    let dir = tempfile::tempdir().unwrap();
    let cli = offline_service(dir.path()).await;
    run_verify(&cli).await;
    let mut s = stored(dir.path());
    let now = chrono::Utc::now().timestamp();
    s.ready = false;
    s.at_unix = now + 600;
    crate::setup::verdict_store::write(dir.path(), &s).unwrap();
    let acting = offline_service(dir.path()).await;
    acting.inner.setup_verdicts.lock().unwrap().insert(
        "demo".into(),
        crate::setup::Verdict {
            ready: true,
            at_unix: now,
            unsatisfied: vec![],
            third_party: vec![],
        },
    );
    assert_eq!(
        acting.carried_setup_verdict("demo").as_tri(),
        &Tri::Known(true)
    );
    assert!(
        acting
            .onboarding_status_for("demo")
            .await
            .readiness_note
            .is_none()
    );
}
