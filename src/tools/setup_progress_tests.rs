//! The limits step for optional packages is owed only during
//! a setup that is still in progress. A Safe that already finished setup stays
//! quiet; an unfinished one still shows the step and its plain reason.

use super::*;
use crate::onboard::corridor::{BASIC_OPS, MandateNeed, STARTER_KIT};
use crate::onboard::quick_setup::{QuickSetupState, StepVerdict};
use crate::onboard::setup_plan::{ProposalTransport, SetupPlan};
use crate::onboarding::{Stage, StageState};
use crate::packages::{registry::InstalledPackage, test_support::*};

const EXTRA: &str = "dialectic/gas-top-up";

fn plan(ids: &[&str]) -> SetupPlan {
    SetupPlan {
        package_ids: ids.iter().map(|s| (*s).to_string()).collect(),
        proposal_transport: ProposalTransport::OwnerExport,
    }
}

/// The demo Safe with an optional, content-only package installed and the
/// selection recorded: what a Safe that took an extra package looks like.
async fn with_optional_package(dir: &std::path::Path) -> Service {
    let svc = crate::tools::tests::offline_service(dir).await;
    let mut raw = content_only_manifest(EXTRA);
    let section = raw["chains"]["8453"].clone();
    raw["chains"] = serde_json::json!({ "1": section });
    sign_manifest(&mut raw, VECTORS_KEY);
    // Under the Safe's own name (status) and the chain's setup name (rail).
    for machine in ["demo", "mainnet-safe"] {
        svc.inner
            .packages
            .install(
                machine,
                InstalledPackage {
                    package_id: EXTRA.to_string(),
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
    let state = svc.settings().state_dir();
    crate::onboard::setup_plan::record(&state, "mainnet", &plan(&[STARTER_KIT, BASIC_OPS, EXTRA]))
        .unwrap();
    svc
}

/// A first setup that has not activated its root yet.
fn mark_in_progress(svc: &Service) {
    svc.inner
        .unrooted
        .write()
        .unwrap()
        .insert("demo".into(), "setup still in progress".into());
}

fn drafted_state(status: &crate::onboarding::OnboardingStatus) -> StageState {
    status
        .stages
        .iter()
        .find(|s| s.stage == Stage::MandateDrafted)
        .unwrap()
        .state
}

#[tokio::test]
async fn a_finished_setup_stays_quiet_about_limits() {
    let dir = tempfile::tempdir().unwrap();
    let svc = with_optional_package(dir.path()).await;
    let cfg = svc.settings().machines["demo"].clone();
    assert!(
        svc.first_setup_complete("demo", &cfg),
        "the fixture is a Safe that finished setup"
    );
    assert!(svc.first_setup_complete_for_chain("mainnet"));

    let facts = svc.onboarding_facts("demo").await;
    assert!(!facts.venue_mandate_required, "no limits step owed");
    assert_eq!(
        drafted_state(&svc.onboarding_status_for("demo").await),
        StageState::Done
    );
    assert_eq!(
        svc.setup_selection_mandate_need_offline(
            "mainnet",
            &plan(&[STARTER_KIT, BASIC_OPS, EXTRA])
        ),
        MandateNeed::None
    );
    assert!(matches!(
        svc.setup_skip_decision("mainnet")
            .verdict_for(QuickSetupState::MandateSigned),
        Some(StepVerdict::Skipped { .. })
    ));
}

#[tokio::test]
async fn an_unfinished_setup_still_owes_limits_and_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let svc = with_optional_package(dir.path()).await;
    mark_in_progress(&svc);
    let cfg = svc.settings().machines["demo"].clone();
    assert!(!svc.first_setup_complete("demo", &cfg));
    assert!(!svc.first_setup_complete_for_chain("mainnet"));

    let facts = svc.onboarding_facts("demo").await;
    assert!(facts.venue_mandate_required, "the limits step is owed");
    assert_ne!(
        drafted_state(&svc.onboarding_status_for("demo").await),
        StageState::Done
    );
    assert_eq!(
        svc.setup_selection_mandate_need_offline(
            "mainnet",
            &plan(&[STARTER_KIT, BASIC_OPS, EXTRA])
        ),
        MandateNeed::Required
    );
    assert!(!matches!(
        svc.setup_skip_decision("mainnet")
            .verdict_for(QuickSetupState::MandateSigned),
        Some(StepVerdict::Skipped { .. })
    ));
    assert_eq!(
        crate::onboard::optional_packages::why_while_setting_up(
            svc.first_setup_complete_for_chain("mainnet"),
            [STARTER_KIT, BASIC_OPS, EXTRA],
        ),
        Some(crate::onboard::optional_packages::WHY_LIMITS)
    );
}

/// Two Safes on one chain. The rail and each Safe's own status
/// must not disagree about the limits step.
async fn two_safes(dir: &std::path::Path, second: &str) -> Service {
    let base = crate::tools::tests::offline_service(dir).await;
    let mut cfg = base.settings().machines["demo"].clone();
    cfg.safe = "0x0000000000000000000000000000000000000003"
        .parse()
        .unwrap();
    let second = second.to_string();
    crate::tools::tests::offline_service_with(dir, move |s| {
        s.machines.insert(second, cfg);
    })
    .await
}

#[tokio::test]
async fn the_chain_setup_safe_answers_for_the_rail() {
    let dir = tempfile::tempdir().unwrap();
    let svc = two_safes(dir.path(), "mainnet-safe").await;
    let settings = svc.settings();
    // Both finished: the rail and both statuses are quiet.
    assert!(svc.first_setup_complete_for_chain("mainnet"));
    // The setup Safe still in progress: the rail owes the step, exactly as
    // that Safe's own status does, while the finished demo Safe stays quiet.
    svc.inner
        .unrooted
        .write()
        .unwrap()
        .insert("mainnet-safe".into(), "in progress".into());
    assert!(!svc.first_setup_complete_for_chain("mainnet"));
    assert!(!svc.first_setup_complete("mainnet-safe", &settings.machines["mainnet-safe"]));
    assert!(svc.first_setup_complete("demo", &settings.machines["demo"]));
}

#[tokio::test]
async fn without_a_setup_safe_every_safe_on_the_chain_must_be_finished() {
    let dir = tempfile::tempdir().unwrap();
    let svc = two_safes(dir.path(), "treasury").await;
    assert!(
        svc.configured_safe_for_chain("mainnet").is_none(),
        "two Safes: no single one is named"
    );
    // Both finished: quiet, as both statuses are.
    assert!(svc.first_setup_complete_for_chain("mainnet"));
    // One unfinished: owed, as that Safe's own status says.
    svc.inner
        .unrooted
        .write()
        .unwrap()
        .insert("treasury".into(), "in progress".into());
    assert!(!svc.first_setup_complete_for_chain("mainnet"));
}
