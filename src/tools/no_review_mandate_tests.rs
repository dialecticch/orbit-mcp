//! A "no review" mandate travels the whole signing path: proposed from an explicit choice,
//! presented with decoded terms that say there is no human checkpoint, and activated as signed.

use rmcp::handler::server::wrapper::Parameters;

use super::write_tools::{PresentMandateForSigningArgs, ProposeGlobalMandateArgs};

fn body(res: &rmcp::model::CallToolResult) -> serde_json::Value {
    let raw = res
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap_or_default();
    serde_json::from_str(&raw).expect("json body")
}

fn profile(no_review: bool) -> crate::policy::profile::Profile {
    serde_json::from_value(serde_json::json!({
        "intent": "yield", "intended_deposit": "10000", "risk": "balanced",
        "allow_debt": false, "no_review": no_review,
    }))
    .unwrap()
}

#[tokio::test]
async fn no_review_round_trips_through_propose_present_and_activation() {
    use crate::policy::mandate::ReviewMode;
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let proposed = svc
        .propose_global_core(ProposeGlobalMandateArgs {
            based_on_proposal: None,
            carry_over: None,
            expected_base: None,
            answers: Default::default(),
            profile: Some(profile(true)),
            accept_scope_contradiction: None,
            overrides: Default::default(),
        })
        .await
        .expect("an explicit no-review choice proposes");
    assert_eq!(proposed["owner_values"]["global.review.mode"], "no_review");

    // Present: the decoded terms say plainly that nobody checks first.
    let shown = body(
        &svc.present_mandate_for_signing(Parameters(PresentMandateForSigningArgs {
            decline: None,
            proposal_id: None,
        }))
        .await
        .expect("presents"),
    );
    let terms = shown["mandate"].to_string();
    assert!(terms.contains("There is no human checkpoint"), "{terms}");
    assert!(
        !terms.contains("Review above"),
        "no review numbers that read as if something waited: {terms}"
    );

    // Activation: the document whose hash the message binds, as signed.
    let pending = svc
        .pipeline()
        .indexer
        .lock()
        .unwrap()
        .list_proposals(chrono::Utc::now().timestamp())
        .unwrap()
        .into_iter()
        .find(|p| p.id == proposed["proposal_id"].as_str().unwrap())
        .expect("pending proposal");
    assert!(
        pending.mandate_toml.contains("mode = \"no_review\""),
        "{}",
        pending.mandate_toml
    );
    assert!(!pending.mandate_toml.contains("above_per_tx"));
    let doc = crate::policy::global::parse_global(&pending.mandate_toml).unwrap();
    svc.pipeline()
        .mandates
        .activate_global(&doc)
        .expect("a no-review document activates");
    let active = svc.pipeline().mandates.active_global().expect("active");
    assert_eq!(active.global.review.unwrap().mode, ReviewMode::None);
}

#[tokio::test]
async fn without_the_choice_the_proposal_keeps_a_review() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let proposed = svc
        .propose_global_core(ProposeGlobalMandateArgs {
            based_on_proposal: None,
            carry_over: None,
            expected_base: None,
            answers: Default::default(),
            profile: Some(profile(false)),
            accept_scope_contradiction: None,
            overrides: Default::default(),
        })
        .await
        .unwrap();
    assert_eq!(
        proposed["owner_values"]["global.review.mode"],
        "veto_window"
    );
}
