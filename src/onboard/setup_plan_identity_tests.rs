//! Orbit's own next steps use the canonical identity, so following one is never refused for
//! an older shape.
use super::*;
use crate::onboard::add_chain_context::{self, ReturnTo};
use crate::onboard::setup_scope;

/// Every `next_action` (and its `or` alternative) as (tool, args).
fn steps(next: &serde_json::Value) -> Vec<(String, serde_json::Value)> {
    let mut out = Vec::new();
    for step in [next, &next["or"]] {
        if let Some(tool) = step["tool"].as_str() {
            out.push((tool.to_owned(), step["args"].clone()));
        }
    }
    out
}

fn assert_canonical(settings: &crate::settings::Settings, tool: &str, args: &serde_json::Value) {
    let n =
        crate::tools::identity_compat::normalize(|| settings.clone(), tool, None, args.as_object());
    assert!(n.refusal.is_none(), "{tool}: {args}: {:?}", n.refusal);
}

#[tokio::test]
async fn every_stage_remedy_names_the_safe_in_the_canonical_shape() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let settings = svc.settings();
    let who = stage_who(&settings, "mainnet", "demo");
    assert_eq!(
        who.identity.as_ref().unwrap()["safe"],
        "demo",
        "the remedy names the Safe"
    );
    for stage in [
        SetupStage::BeforeReview,
        SetupStage::CompleteWithoutRoot,
        SetupStage::BoundInitialBatch,
        SetupStage::Rooted,
    ] {
        let remedy = stage_remedy_for(stage, "mainnet", Some(&who));
        for (tool, mut args) in steps(&remedy.next_action) {
            if tool == "compose_root" {
                continue; // name-only `safe`, not in the identity table
            }
            assert!(args.get("setup_scope").is_none(), "{tool}: {args}");
            args["package_ids"] = serde_json::json!([]);
            if tool != "select_setup_packages" {
                args.as_object_mut().unwrap().remove("package_ids");
            }
            assert_canonical(&settings, &tool, &args);
        }
    }
}

#[tokio::test]
async fn an_added_network_remedy_carries_its_source_and_revision() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let mut settings = svc.settings();
    let demo = settings.machines["demo"].clone();
    let read = add_chain_context::read(
        &settings,
        &add_chain_context::Args {
            source_safe: "demo".into(),
            expected_source_safe: demo.safe,
            expected_source_chain_id: 1,
            destination_chain: "base".into(),
            destination_safe: None,
            expected_destination_safe: None,
            return_to: ReturnTo::ManageNetworks,
        },
    )
    .unwrap();
    let scope = setup_scope::from_canonical(
        &settings,
        "base",
        &setup_scope::SetupIdentity {
            source_safe: Some("demo".into()),
            context_revision: read["revision"].as_str().map(str::to_owned),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    let identity = setup_scope::validate(&settings, "base", Some(&scope)).unwrap();
    setup_scope::bind(&settings, &identity).unwrap();
    let mut destination = demo.clone();
    destination.chain = "base".into();
    settings.machines.insert("base-safe".into(), destination);
    let who = stage_who(&settings, "base", "base-safe");
    let identity = who.identity.clone().unwrap();
    assert_eq!(identity["source_safe"], "demo");
    assert!(identity["context_revision"].is_string());
    let remedy = stage_remedy_for(SetupStage::BoundInitialBatch, "base", Some(&who));
    for (tool, args) in steps(&remedy.next_action) {
        assert_eq!(
            args["context_revision"], identity["context_revision"],
            "{tool}"
        );
        assert_canonical(&settings, &tool, &args);
    }
    // A call that changed what the user confirmed answers with the revision.
    let mut answer = serde_json::json!({});
    setup_scope::add_context_revision(&mut answer, &settings, "base", Some(&scope));
    assert!(answer["context_revision"].is_string(), "{answer}");
    // Outside an add-network setup the answer is left alone.
    let mut plain = serde_json::json!({});
    setup_scope::add_context_revision(&mut plain, &settings, "mainnet", None);
    assert_eq!(plain, serde_json::json!({}));
}
