//! A free setup with optional packages routes the run into the mandate step; the stop says why in
//! plain words, and once the owner's limits are proposed the compose gate opens. A free setup with
//! only the corridor packages is unchanged.

use super::*;
use crate::onboard::corridor::{BASIC_OPS, MandateNeed, STARTER_KIT};
use crate::onboard::quick_setup::{QuickSetupState, StepVerdict};
use crate::onboard::setup_plan::{ProposalTransport, SetupPlan};
use crate::packages::{registry::InstalledPackage, test_support::*};
use crate::tools::RecordQuickSetupInputsArgs;

const OWNER: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";
const OPTIONAL: [&str; 3] = [
    "dialectic/erc20-transfers",
    "dialectic/gas-top-up",
    "dialectic/tokenized-stocks",
];

fn plan(ids: &[&str]) -> SetupPlan {
    SetupPlan {
        package_ids: ids.iter().map(|s| (*s).to_string()).collect(),
        proposal_transport: ProposalTransport::OwnerExport,
    }
}

fn install(svc: &Service, machine: &str, raw: serde_json::Value) {
    let mut raw = raw;
    sign_manifest(&mut raw, VECTORS_KEY);
    svc.inner
        .packages
        .install(
            machine,
            InstalledPackage {
                package_id: raw["package_id"].as_str().unwrap().to_string(),
                version: "1.0.0".into(),
                installed_at_unix: 0,
                api_key: None,
                manifest: crate::packages::verify_manifest(&raw).unwrap(),
                content_hash: crate::packages::raw_manifest_content_hash(&raw),
                signed_manifest: None,
            },
        )
        .unwrap();
}

/// Records the free plan the way the wizard does: no preset, no anchor.
async fn record_free(svc: &Service, ids: &[&str]) {
    let state = svc.settings().state_dir();
    crate::onboard::setup_plan::record(&state, "mainnet", &plan(ids)).unwrap();
    crate::onboard::setup_plan::mark_selection_recorded(&state, "mainnet").unwrap();
    svc.record_quick_setup_inputs(Parameters(RecordQuickSetupInputsArgs {
        setup_scope: Some(crate::tools::tests::fixture_setup_scope(svc)),
        setup_plan: None,
        chain: "mainnet".into(),
        signers: vec![OWNER.into()],
        threshold: 1,
        tier: Some("free".into()),
        preset: None,
        balance_anchor: None,
        allow_debt: None,
        module_cooldown_seconds: None,
        style: None,
    }))
    .await
    .expect("records the free plan");
}

#[tokio::test]
async fn the_free_optional_package_deadlock_now_completes() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    // A first setup still in progress (its root is not active yet): the limits step is owed only then.
    svc.inner
        .unrooted
        .write()
        .unwrap()
        .insert("demo".into(), "setup still in progress".into());
    let mut ids = vec![STARTER_KIT, BASIC_OPS];
    ids.extend(OPTIONAL);
    record_free(&svc, &ids).await;

    // 1. The rail offers the mandate step instead of skipping it.
    for optional in OPTIONAL {
        assert_eq!(
            svc.setup_selection_mandate_need_offline(
                "mainnet",
                &plan(&[STARTER_KIT, BASIC_OPS, optional])
            ),
            MandateNeed::Required,
            "{optional}"
        );
    }
    assert!(
        !matches!(
            svc.setup_skip_decision("mainnet")
                .verdict_for(QuickSetupState::MandateSigned),
            Some(StepVerdict::Skipped { .. })
        ),
        "the mandate step is owed, not skipped"
    );

    // 2. The free plan never asked the limits, so the stop says why and how.
    let generation = svc.generate_mandate_from_recorded("mainnet").await;
    assert!(generation["never_asked"].is_array(), "{generation}");
    let next = corridor_next(
        &serde_json::json!({"mandate_generation": generation}),
        Some("demo"),
        false,
    );
    assert!(
        next.contains(crate::onboard::optional_packages::WHY_LIMITS),
        "{next}"
    );

    // 3. A package that needs the drafted mandate before its root is
    //    composed: refused before the owner's limits exist, open after.
    let mut venue = demo_manifest("dialectic/tokenized-stocks", None);
    let section = venue["chains"]["8453"].clone();
    venue["chains"] = serde_json::json!({ "1": section });
    install(&svc, "demo", venue);
    let gate = |status: &crate::onboarding::OnboardingStatus| {
        crate::onboarding::require(
            status,
            crate::onboarding::Stage::MandateDrafted,
            "compose_root",
        )
    };
    assert!(gate(&svc.onboarding_status_for("demo").await).is_err());
    svc.propose_global_core(ProposeGlobalMandateArgs {
        based_on_proposal: None,
        carry_over: None,
        expected_base: None,
        answers: Default::default(),
        profile: Some(
            serde_json::from_value(serde_json::json!({
                "intent": "yield", "intended_deposit": "1000", "risk": "cautious",
            }))
            .unwrap(),
        ),
        accept_scope_contradiction: None,
        overrides: Default::default(),
    })
    .await
    .expect("the owner's limits propose");
    gate(&svc.onboarding_status_for("demo").await)
        .expect("with the limits drafted, composing the optional packages is allowed");
    // The run's own step reads the pending proposal, not a gap.
    let again = svc.generate_mandate_from_recorded("mainnet").await;
    assert!(again["pending_id"].is_string(), "{again}");
}

#[tokio::test]
async fn a_free_setup_without_optional_packages_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    record_free(&svc, &[STARTER_KIT, BASIC_OPS]).await;
    assert_eq!(
        svc.setup_selection_mandate_need_offline("mainnet", &plan(&[STARTER_KIT, BASIC_OPS])),
        MandateNeed::None
    );
    match svc
        .setup_skip_decision("mainnet")
        .verdict_for(QuickSetupState::MandateSigned)
    {
        Some(StepVerdict::Skipped { reason }) => assert_eq!(
            reason,
            crate::onboard::corridor::skip_mandate_first_sitting_reason()
        ),
        other => panic!("the mandate step stays skipped: {other:?}"),
    }
    let status = svc.onboarding_status_for("demo").await;
    let drafted = status
        .stages
        .iter()
        .find(|s| s.stage == crate::onboarding::Stage::MandateDrafted)
        .unwrap();
    assert_eq!(drafted.state, crate::onboarding::StageState::Done);
}
