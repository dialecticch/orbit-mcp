//! A finished Safe has no current stage, and `feed_live` says the paid plan
//! lapsed instead of reading `active` while the curator answers 402.

use super::*;
use crate::onboarding::{Stage, StageFacts, StageState, status};
use crate::truth::Tri;

/// Every setup stage done, as a Safe whose owner batch executed and which
/// holds funds looks.
fn finished_facts(feeds_lapsed: &[&str]) -> StageFacts {
    let yes = || Tri::Known(true);
    StageFacts {
        chains: vec!["base".into()],
        identity_verified: yes(),
        operator_key: yes(),
        guardian_key: yes(),
        discovery: Some(yes()),
        scope: Some(yes()),
        holdings_to_choose: Tri::Known(false),
        curator_auth: yes(),
        packages_installed: 2,
        feeds_authenticated: yes(),
        venue_mandate_required: true,
        mandate_drafted: yes(),
        mandate_active: crate::governance::MandateActive::for_test(yes()),
        rooted: crate::instructions::library::Rootedness::for_test(yes()),
        root_active_onchain: crate::instructions::verify::RootOnChain::for_test(yes()),
        setup_ready: crate::setup::CarriedReadiness::for_test(Tri::unknown(
            "verify_setup has not run",
        )),
        funded: yes(),
        portfolio_agrees: yes(),
        operator_gas: crate::setup::GasSufficiency::for_test(yes()),
        guardian_registered: yes(),
        guardian_gas: crate::setup::GasSufficiency::for_test(yes()),
        // The freshness read alone said "not fresh", which made the stage `active`.
        feed_fresh: Tri::Known(false),
        feeds_lapsed: feeds_lapsed.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

#[test]
fn a_finished_safe_with_a_lapsed_plan_has_no_current_stage() {
    let st = status("base-safe", &finished_facts(&["dialectic/usd-yield"]));
    let feed = st
        .stages
        .iter()
        .find(|s| s.stage == Stage::FeedLive)
        .unwrap();
    assert_eq!(feed.state, StageState::Blocked);
    assert!(
        feed.blocking_reason
            .as_deref()
            .is_some_and(|r| r.contains("lapsed") && r.contains("dialectic/usd-yield")),
        "{:?}",
        feed.blocking_reason
    );
    assert!(
        feed.next_action.contains("get_billing_status"),
        "{}",
        feed.next_action
    );
    assert_eq!(st.current, None);
    assert!(!st.ready);
    assert_eq!(st.disposition, "incomplete");

    // The status as the tool builds it: a stale rail cursor from another
    // chain's quick-setup receipts, then the stage cursor settles it.
    let mut body = serde_json::to_value(&st).unwrap();
    body["current_stage_id"] = serde_json::json!("proposer_set");
    settle_stage_cursor(&mut body, st.current.map(|s| s.label()));
    // Never null: nothing is the stage to work on, so the id names the first
    // stage that is not done: the blocked feed.
    assert_eq!(body["current_stage_id"], "feed_live");
    let feed_state = body["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["stage"] == "feed_live")
        .unwrap()["state"]
        .clone();
    assert_eq!(feed_state, "blocked");

    // Without a lapse the same Safe's stale feed is still the stage to
    // work on, and the id names that stage, never a rail step.
    let st = status("base-safe", &finished_facts(&[]));
    assert_eq!(st.current, Some(Stage::FeedLive));
    let mut body = serde_json::to_value(&st).unwrap();
    body["current_stage_id"] = serde_json::json!("proposer_set");
    settle_stage_cursor(&mut body, st.current.map(|s| s.label()));
    assert_eq!(body["current_stage_id"], "feed_live");

    // Before the owner batch executes, the rail's cursor stands.
    let mut early = serde_json::json!({
        "stages": [{"stage": "batch_executed", "state": "active"}],
        "current_stage_id": "proposer_set",
    });
    settle_stage_cursor(&mut early, Some("batch_executed"));
    assert_eq!(early["current_stage_id"], "proposer_set");
}

/// Every stage row has a stable id, and a Safe with every stage done names the
/// documented finished id, not null.
#[test]
fn every_stage_has_an_id_and_a_finished_safe_names_done() {
    let mut facts = finished_facts(&[]);
    facts.feed_fresh = Tri::Known(true);
    let st = status("base-safe", &facts);
    assert_eq!(st.current, None);
    assert!(st.stages.iter().all(|s| s.state == StageState::Done));
    let mut body = serde_json::to_value(&st).unwrap();
    body["current_stage_id"] = serde_json::json!("proposer_set");
    settle_stage_cursor(&mut body, st.current.map(|s| s.label()));
    assert_eq!(body["current_stage_id"], FINISHED_STAGE_ID);
    assert_eq!(FINISHED_STAGE_ID, "done");
    let rows = body["stages"].as_array().unwrap();
    assert_eq!(rows.len(), Stage::ALL.len());
    for (row, stage) in rows.iter().zip(Stage::ALL) {
        assert_eq!(row["id"], stage.label(), "{row}");
        assert_eq!(row["id"], row["stage"]);
    }

    // Mid-setup too: the ids are there and the rail's cursor stands.
    let mut early = serde_json::json!({
        "stages": [{"stage": "identity_ok", "state": "active"}],
        "current_stage_id": "safe_deployed",
    });
    settle_stage_cursor(&mut early, Some("identity_ok"));
    assert_eq!(early["stages"][0]["id"], "identity_ok");
    assert_eq!(early["current_stage_id"], "safe_deployed");
}
