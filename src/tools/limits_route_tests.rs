//! The limits step is routed consistently by the rail, the status, compose_root and the run:
//! a package that needs limits with nothing drafted waits on the owner's limits form.

use super::*;
use crate::onboard::corridor::{BASIC_OPS, STARTER_KIT};
use crate::onboard::quick_setup::{QuickSetupState, StepVerdict};
use crate::onboard::setup_plan::{ProposalTransport, SetupPlan};
use crate::onboarding::{Stage, StageState};
use crate::packages::{registry::InstalledPackage, test_support::*};
use crate::tools::write_tools::ProposeGlobalMandateArgs;
use crate::tools::{OnboardingStatusArgs, RecordQuickSetupInputsArgs};
use rmcp::handler::server::wrapper::Parameters;

const OWNER: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";
/// A package with deposit positions, as orbit-free's are: it needs limits by
/// its signed manifest, not only by being optional.
const VENUE: &str = "dialectic/orbit-free";

fn plan(ids: &[&str]) -> SetupPlan {
    SetupPlan {
        package_ids: ids.iter().map(|s| (*s).to_string()).collect(),
        proposal_transport: ProposalTransport::OwnerExport,
    }
}

fn install(svc: &Service, machine: &str, mut raw: serde_json::Value) {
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

fn venue_manifest() -> serde_json::Value {
    let mut venue = demo_manifest(VENUE, None);
    let section = venue["chains"]["8453"].clone();
    venue["chains"] = serde_json::json!({ "1": section });
    venue
}

/// The free plan as the wizard records it: no preset, no amount.
async fn setup_in_progress(dir: &std::path::Path, ids: &[&str]) -> Service {
    let svc = crate::tools::tests::offline_service(dir).await;
    svc.inner
        .unrooted
        .write()
        .unwrap()
        .insert("demo".into(), "setup still in progress".into());
    let state = svc.settings().state_dir();
    crate::onboard::setup_plan::record(&state, "mainnet", &plan(ids)).unwrap();
    crate::onboard::setup_plan::mark_selection_recorded(&state, "mainnet").unwrap();
    svc.record_quick_setup_inputs(Parameters(RecordQuickSetupInputsArgs {
        setup_scope: Some(crate::tools::tests::fixture_setup_scope(&svc)),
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
    svc
}

/// The rail's mandate step as the evidence pass leaves it: an owner wait.
fn owner_wait() -> Vec<(QuickSetupState, StepVerdict)> {
    vec![(
        QuickSetupState::MandateSigned,
        StepVerdict::Waiting {
            on: crate::onboard::quick_setup::owner_ceremony_instruction(
                QuickSetupState::MandateSigned,
            ),
            actor: crate::onboard::driver_api::Actor::User,
        },
    )]
}

fn stage(status: &crate::onboarding::OnboardingStatus, s: Stage) -> crate::onboarding::StageReport {
    status.stages.iter().find(|r| r.stage == s).unwrap().clone()
}

async fn status_body(svc: &Service) -> serde_json::Value {
    let res = svc
        .get_onboarding_status(Parameters(OnboardingStatusArgs {
            detail: None,
            machine: Some("demo".into()),
            chain: Some("mainnet".into()),
        }))
        .await
        .unwrap();
    match &res.content[0].raw {
        rmcp::model::RawContent::Text(t) => serde_json::from_str(&t.text).unwrap(),
        _ => panic!("expected text"),
    }
}

fn assert_limits_owed(status: &crate::onboarding::OnboardingStatus, when: &str) {
    for s in [Stage::MandateDrafted, Stage::MandateSigned] {
        let row = stage(status, s);
        assert_ne!(row.state, StageState::Done, "{when}: {s:?} {row:?}");
        assert_ne!(
            row.blocking_reason.as_deref(),
            Some(crate::onboard::corridor::no_mandate_reason()),
            "{when}: {s:?}"
        );
        assert_ne!(
            row.next_action,
            crate::onboard::corridor::no_mandate_reason(),
            "{when}: {s:?}"
        );
    }
}

#[tokio::test]
async fn s2_qwen_limits_owed_and_unanswered_read_the_same_everywhere() {
    let dir = tempfile::tempdir().unwrap();
    let ids = [STARTER_KIT, BASIC_OPS, VENUE, "dialectic/gas-top-up"];
    let svc = setup_in_progress(dir.path(), &ids).await;

    // Before the packages are installed: the status reads the selection,
    // not only what is installed.
    assert_limits_owed(&svc.onboarding_status_for("demo").await, "before installs");

    // After the installs.
    install(&svc, "demo", venue_manifest());
    install(&svc, "demo", content_only_manifest(STARTER_KIT));
    let status = svc.onboarding_status_for("demo").await;
    assert_limits_owed(&status, "after installs");

    // compose_root's gate gives the same answer as the status.
    assert!(svc.mandate_required_for_ids("demo", ids.iter().map(|s| s.to_string())));
    assert!(
        crate::onboarding::require(&status, Stage::MandateDrafted, "compose_root").is_err(),
        "compose_root refuses, as the status says"
    );

    // The rail: the step is owed (not skipped) and, with nothing drafted and
    // no answers to draft from, it waits on the owner (the page's limits
    // form), never "pending".
    assert!(!matches!(
        svc.setup_skip_decision("mainnet")
            .verdict_for(QuickSetupState::MandateSigned),
        Some(StepVerdict::Skipped { .. })
    ));
    let mut rail = owner_wait();
    svc.mandate_wait_needs_a_proposal("mainnet", &mut rail);
    match &rail[0].1 {
        StepVerdict::Waiting { on, actor } => {
            assert_eq!(*actor, crate::onboard::driver_api::Actor::User);
            assert_eq!(
                on,
                &crate::onboard::optional_packages::limits_not_answered_next("demo")
            );
        }
        other => panic!("the limits step waits on the owner: {other:?}"),
    }

    // The run stops on the same fact (never_asked -> "not drafted").
    let generation = svc.generate_mandate_from_recorded("mainnet").await;
    assert!(generation["never_asked"].is_array(), "{generation}");

    // The typed field the page routes on, and the reason its form needs.
    let body = status_body(&svc).await;
    let prereq = &body["batch_prerequisites"];
    assert_eq!(
        prereq["mandate"],
        serde_json::json!({
            "required": true, "drafted": false,
            "pending_proposal": false, "answers_needed": true,
            // No signed limits to carry over.
            "uncovered": false,
        }),
        "{prereq}"
    );
    assert_eq!(
        prereq["mandate_why"],
        crate::onboard::optional_packages::WHY_LIMITS,
        "{prereq}"
    );
    // The wait question the owner batch stops on, served before it does.
    assert!(
        prereq["module_wait"]["chosen_seconds"].is_null(),
        "{prereq}"
    );
    assert_eq!(prereq["module_wait"]["can_save"], true);
    assert_eq!(
        prereq["module_wait"]["question"],
        crate::setup::cooldowns::QUESTION
    );
    assert_eq!(
        prereq["module_wait"]["options_seconds"],
        serde_json::json!(crate::setup::cooldowns::OPTIONS_SECONDS)
    );
    // The status cursor follows the rail onto the limits step.
    for s in body["stages"].as_array().unwrap() {
        if s["stage"] == "mandate_drafted" || s["stage"] == "mandate_signed" {
            assert_ne!(s["state"], "done", "{s}");
        }
    }

    // Once the owner's limits are proposed: the sign card, not the form.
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
    let mut rail = owner_wait();
    svc.mandate_wait_needs_a_proposal("mainnet", &mut rail);
    assert_eq!(rail, owner_wait(), "a pending proposal: the owner signs it");
    let route = svc.setup_mandate_route("demo", &svc.settings().machines["demo"]);
    assert_eq!(
        route,
        serde_json::json!({
            "required": true, "drafted": true,
            "pending_proposal": true, "answers_needed": false,
            "uncovered": false,
        })
    );
    let status = svc.onboarding_status_for("demo").await;
    assert_eq!(
        stage(&status, Stage::MandateDrafted).state,
        StageState::Done
    );
}

/// The answers were recorded, so the run drafts the proposal itself: the
/// owner is not asked again, and the page is told so.
#[tokio::test]
async fn recorded_limits_answers_leave_the_step_to_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let svc = setup_in_progress(dir.path(), &[STARTER_KIT, BASIC_OPS, VENUE]).await;
    let mut inputs = svc
        .quick_setup_store()
        .get("mainnet", QuickSetupState::CollectInputs)
        .unwrap()
        .unwrap();
    let mut answers = inputs.inputs.clone().unwrap();
    answers.preset = Some("cautious".into());
    answers.balance_anchor = Some("1000".into());
    inputs.inputs = Some(answers);
    svc.quick_setup_store().put(&inputs).unwrap();
    assert!(!svc.limits_answers_missing("mainnet"));

    let mut rail = owner_wait();
    svc.mandate_wait_needs_a_proposal("mainnet", &mut rail);
    assert_eq!(
        rail[0].1,
        StepVerdict::NotDone(crate::onboard::quick_setup::MANDATE_NOT_DRAFTED.to_string())
    );
    let route = svc.setup_mandate_route("demo", &svc.settings().machines["demo"]);
    assert_eq!(route["required"], true);
    assert_eq!(route["drafted"], false);
    assert_eq!(route["answers_needed"], false);
}

/// A corridor-only selection (starter-kit + basic-ops) still needs no
/// mandate: the stages are done with the corridor reason, the rail skips the
/// step, and the page is told nothing is required.
#[tokio::test]
async fn a_corridor_only_selection_still_needs_no_mandate() {
    let dir = tempfile::tempdir().unwrap();
    let svc = setup_in_progress(dir.path(), &[STARTER_KIT, BASIC_OPS]).await;
    let status = svc.onboarding_status_for("demo").await;
    for s in [Stage::MandateDrafted, Stage::MandateSigned] {
        let row = stage(&status, s);
        assert_eq!(row.state, StageState::Done, "{s:?}");
        assert_eq!(
            row.blocking_reason.as_deref(),
            Some(crate::onboard::corridor::no_mandate_reason()),
            "{s:?}"
        );
    }
    assert!(matches!(
        svc.setup_skip_decision("mainnet")
            .verdict_for(QuickSetupState::MandateSigned),
        Some(StepVerdict::Skipped { .. })
    ));
    let route = svc.setup_mandate_route("demo", &svc.settings().machines["demo"]);
    assert_eq!(route["required"], false);
    assert_eq!(route["answers_needed"], false);
}

/// A composed-root record counts as composed only while the first setup is in progress.
/// A finished Safe never reads composed from an old first-setup record.
#[tokio::test]
async fn a_composed_record_counts_only_during_first_setup() {
    let dir = tempfile::tempdir().unwrap();
    let svc = setup_in_progress(dir.path(), &[STARTER_KIT, BASIC_OPS]).await;
    let calibers = svc.settings().state_dir().join("calibers");
    std::fs::create_dir_all(&calibers).unwrap();
    std::fs::copy(
        crate::tools::tests::ROOTFILE_FIXTURE,
        calibers.join("demo-1700000000.rootfile.toml"),
    )
    .unwrap();
    assert!(
        svc.onboarding_facts("demo").await.root_composed,
        "in progress: the composed root waits for the owner batch"
    );
    // The same record on a Safe that finished setup.
    svc.inner.unrooted.write().unwrap().remove("demo");
    assert!(svc.first_setup_complete("demo", &svc.settings().machines["demo"]));
    assert!(!svc.onboarding_facts("demo").await.root_composed);
}

/// A Safe that finished setup is never handed the wait question, chosen or not.
#[tokio::test]
async fn a_finished_safe_gets_no_wait_question() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    assert!(svc.first_setup_complete("demo", &svc.settings().machines["demo"]));
    assert_eq!(
        crate::setup::cooldowns::chosen_seconds(&svc.settings().state_dir(), "mainnet"),
        None,
        "no choice recorded"
    );
    let body = status_body(&svc).await;
    let prereq = &body["batch_prerequisites"];
    assert!(prereq.is_object(), "{body}");
    assert!(prereq["module_wait"].is_null(), "{prereq}");
}

/// What the page's wait route writes (`cooldowns::save`) is what the status serves and what the
/// owner batch's plan reads, so the batch stops only on an unchosen wait (decided by the plan's
/// `cooldown_choice_needed`).
#[tokio::test]
async fn the_page_saved_wait_reaches_the_status_and_the_batch_plan() {
    use crate::setup::{CheckStatus, cooldowns, requirements::Requirement};
    let dir = tempfile::tempdir().unwrap();
    let svc = setup_in_progress(dir.path(), &[STARTER_KIT, BASIC_OPS]).await;
    let state = svc.settings().state_dir();
    let body = status_body(&svc).await;
    assert!(
        body["batch_prerequisites"]["module_wait"]["chosen_seconds"].is_null(),
        "{body}"
    );
    assert_eq!(
        body["batch_prerequisites"]["module_wait"]["record_route"],
        cooldowns::ROUTE
    );

    let plan_for = |svc: &Service| {
        let settings = svc.settings();
        let cfg = settings.machines["demo"].clone();
        let libs = svc.libraries();
        let reqs = crate::setup::requirements::derive("demo", &cfg, &libs["demo"], &settings, None);
        // A module with no wait set on chain: the batch must set one.
        let pairs: Vec<_> = reqs
            .into_iter()
            .filter(|r| matches!(r, Requirement::ModuleCooldown { .. }))
            .map(|r| (r, CheckStatus::Missing))
            .collect();
        assert!(!pairs.is_empty());
        crate::onboard::plan_calls(
            "demo",
            &cfg,
            Some(false),
            Some(alloy::primitives::B256::ZERO),
            None,
            &pairs,
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &crate::onboard::setup_batch::ModulePrediction::NotRead,
        )
    };
    assert!(
        plan_for(&svc).cooldown_choice_needed,
        "no choice: the batch stops"
    );

    // What POST /api/setup/module-cooldown writes.
    cooldowns::save(&state, 1, 600).unwrap();
    let body = status_body(&svc).await;
    assert_eq!(
        body["batch_prerequisites"]["module_wait"]["chosen_seconds"], 600,
        "{body}"
    );
    assert!(
        !plan_for(&svc).cooldown_choice_needed,
        "with the page's choice the batch no longer stops on the wait"
    );
}
