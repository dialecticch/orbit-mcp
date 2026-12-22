//! Onboarding answers: catalog wording, stored setup plan echo, backup wording, care-level wait.

use super::*;
use crate::tools::tests::{offline_service, offline_service_with};

const SAFE: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";

fn json(r: CallToolResult) -> serde_json::Value {
    serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
}

fn list_args() -> crate::tools::ListPackagesArgs {
    crate::tools::ListPackagesArgs {
        strategy_type: None,
        asset: None,
        chain: None,
        tier: None,
    }
}

/// Before any Safe exists, the catalog answers in plain words that setup gets the access key,
/// instead of asking for a key purchase.
#[tokio::test]
async fn a_fresh_install_is_told_the_catalog_opens_after_setup() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service_with(dir.path(), |s| {
        s.packages.catalog_url = Some(crate::packages::catalog::default_catalog_url());
        for m in s.machines.values_mut() {
            m.safe = alloy::primitives::Address::ZERO;
        }
    })
    .await;
    let v = json(svc.list_packages(Parameters(list_args())).await.unwrap());
    assert_eq!(v["catalog_readable"], false, "{v}");
    assert_eq!(v["packages"], serde_json::json!([]));
    assert_eq!(
        v["tell_the_user"],
        crate::tools::package_tools::CATALOG_AFTER_SETUP
    );
    let words = v["tell_the_user"].as_str().unwrap();
    assert!(!words.contains("WETH") && !words.contains('`'), "{words}");
    assert!(v["next"].as_str().unwrap().contains("quick setup"), "{v}");

    // With a Safe set up, a missing key is still the catalog's own refusal.
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service_with(dir.path(), |s| {
        s.packages.catalog_url = Some(crate::packages::catalog::default_catalog_url());
    })
    .await;
    assert!(svc.list_packages(Parameters(list_args())).await.is_err());
}

fn inputs(svc: &Service, wait: Option<u64>) -> crate::tools::RecordQuickSetupInputsArgs {
    crate::tools::RecordQuickSetupInputsArgs {
        setup_scope: Some(crate::tools::tests::fixture_setup_scope(svc)),
        setup_plan: None,
        chain: "mainnet".into(),
        signers: vec![SAFE.into()],
        threshold: 1,
        tier: None,
        preset: None,
        balance_anchor: None,
        allow_debt: None,
        module_cooldown_seconds: wait,
        style: None,
    }
}

/// The answer echoes the stored setup plan, route and wait, and while the wait isn't chosen,
/// `next` asks it before setup runs.
#[tokio::test]
async fn recorded_inputs_echo_what_was_stored_and_ask_the_wait_first() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let v = json(
        svc.record_quick_setup_inputs(Parameters(inputs(&svc, None)))
            .await
            .unwrap(),
    );
    let stored = crate::onboard::setup_plan::resolve(&svc.settings().state_dir(), "mainnet")
        .unwrap()
        .unwrap();
    assert_eq!(
        v["recorded"]["setup_plan"],
        serde_json::json!(stored),
        "{v}"
    );
    assert_eq!(
        v["recorded"]["proposal_transport"],
        serde_json::json!(stored.proposal_transport)
    );
    assert_eq!(
        v["recorded"]["module_cooldown_seconds"],
        serde_json::Value::Null
    );
    assert_eq!(
        v["module_wait"]["question"],
        crate::setup::cooldowns::QUESTION
    );
    let next = v["next"].as_str().unwrap();
    assert!(next.contains("module_wait.question"), "{next}");
    assert!(next.contains("module_cooldown_seconds"), "{next}");
    assert!(next.contains("follow that answer's next"), "{next}");

    // Answered: echoed, and nothing is left to ask.
    let v = json(
        svc.record_quick_setup_inputs(Parameters(inputs(&svc, Some(120))))
            .await
            .unwrap(),
    );
    assert_eq!(v["recorded"]["module_cooldown_seconds"], 120, "{v}");
    assert!(v.get("module_wait").is_none(), "{v}");
    assert_eq!(
        v["next"],
        crate::onboarding_quick_setup::inputs_recorded_next()
    );
}

fn surface(name: &str, chain: Option<&str>) -> Parameters<RecordOnboardingSurfaceArgs> {
    Parameters(RecordOnboardingSurfaceArgs {
        surface: name.into(),
        chain: chain.map(str::to_owned),
        browser_access: None,
        browser_evidence: None,
    })
}

/// A new install with nothing recorded yet.
async fn blank_service(dir: &std::path::Path) -> Service {
    offline_service_with(dir, |s| {
        for m in s.machines.values_mut() {
            m.safe = alloy::primitives::Address::ZERO;
        }
    })
    .await
}

/// With one network to start on, choosing chat records it in the same call, and the owner is told
/// once.
#[tokio::test]
async fn choosing_chat_records_the_only_starting_network() {
    let dir = tempfile::tempdir().unwrap();
    let svc = blank_service(dir.path()).await;
    let v = json(
        svc.record_onboarding_surface(surface("chat", None))
            .await
            .unwrap(),
    );
    assert_eq!(v["chain"], "base", "{v}");
    assert_eq!(
        crate::onboard::surface::load_chain(&svc.settings().state_dir()).as_deref(),
        Some("base")
    );
    let next = v["next"].as_str().unwrap();
    assert!(
        next.starts_with("Initial setup runs on Base; Ethereum (mainnet)"),
        "{next}"
    );
    assert!(next.contains("create_operator_keystore"), "{next}");
    assert!(!next.contains("record_onboarding_surface"), "{next}");

    // The wizard asks for its own choices, and an install with a Safe has nothing to start.
    let dir = tempfile::tempdir().unwrap();
    let svc = blank_service(dir.path()).await;
    let v = json(
        svc.record_onboarding_surface(surface("wizard", None))
            .await
            .unwrap(),
    );
    assert!(v["chain"].is_null(), "{v}");
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let v = json(
        svc.record_onboarding_surface(surface("chat", None))
            .await
            .unwrap(),
    );
    assert!(v["chain"].is_null(), "{v}");
}

/// Moving from the page to chat goes on from where setup was: once the agent's key exists, nobody
/// is told to create it again.
#[tokio::test]
async fn moving_to_chat_does_not_start_over() {
    let dir = tempfile::tempdir().unwrap();
    let svc = blank_service(dir.path()).await;
    svc.record_onboarding_surface(surface("wizard", Some("base")))
        .await
        .unwrap();
    let before = json(
        svc.record_onboarding_surface(surface("chat", None))
            .await
            .unwrap(),
    );
    assert!(
        before["next"]
            .as_str()
            .unwrap()
            .contains("Create the operator key now"),
        "{before}"
    );
    let keystore = svc.settings().state_dir().join("keystore");
    std::fs::create_dir_all(&keystore).unwrap();
    std::fs::write(keystore.join("operator.json"), "{}").unwrap();
    let after = json(
        svc.record_onboarding_surface(surface("chat", None))
            .await
            .unwrap(),
    );
    assert_eq!(
        after["next"],
        crate::onboard::linear::CONTINUE_IN_CHAT,
        "{after}"
    );
}

/// The keystore answer says setup does not wait for the backup and that it is asked once setup
/// is done.
#[tokio::test]
async fn the_keystore_answer_agrees_that_the_backup_can_wait() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    std::fs::write(
        dir.path().join("config.toml"),
        "[rpc_urls]\nmainnet = \"http://127.0.0.1:1\"\n",
    )
    .unwrap();
    let v = json(
        svc.create_operator_keystore(Parameters(crate::tools::write_tools::CreateKeystoreArgs {
            role: None,
        }))
        .await
        .unwrap(),
    );
    assert_eq!(v["recovery_backup"]["can_defer"], true, "{v}");
    let next = v["next"].as_str().unwrap();
    assert_eq!(v["recovery_backup"]["blocks_setup"], false, "{v}");
    assert!(
        next.contains("Setup does not wait for the recovery backup"),
        "{next}"
    );
    assert!(next.contains("record_rpc_profile"), "{next}");
    let tell = v["backup"]["tell_the_user"].as_str().unwrap();
    assert!(tell.contains("Once setup is done"), "{tell}");
}

/// The care level sets the wait when no wait is passed, and the answer says where it came from;
/// an explicit wait still wins.
#[tokio::test]
async fn the_care_level_sets_the_wait_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let mut args = inputs(&svc, None);
    args.preset = Some("balanced".into());
    let v = json(
        svc.record_quick_setup_inputs(Parameters(args))
            .await
            .unwrap(),
    );
    assert_eq!(v["recorded"]["module_cooldown_seconds"], 120, "{v}");
    assert_eq!(v["module_wait"]["source"], "care_level", "{v}");
    assert_eq!(v["module_wait"]["chosen_seconds"], 120, "{v}");
    assert!(v["module_wait"].get("question").is_none(), "{v}");
    assert_eq!(
        v["next"],
        crate::onboarding_quick_setup::inputs_recorded_next()
    );

    let mut args = inputs(&svc, Some(1800));
    args.preset = Some("active".into());
    let v = json(
        svc.record_quick_setup_inputs(Parameters(args))
            .await
            .unwrap(),
    );
    assert_eq!(v["recorded"]["module_cooldown_seconds"], 1800, "{v}");
    assert!(v.get("module_wait").is_none(), "{v}");
}

/// A care level recorded later never replaces an explicit wait, and a care-level wait follows a
/// new care level.
#[tokio::test]
async fn an_explicit_wait_wins_over_a_later_care_level() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let wait = |svc: &Service| {
        crate::setup::cooldowns::chosen_seconds(&svc.settings().state_dir(), "mainnet")
    };
    // Care level, then another care level: it follows.
    let mut args = inputs(&svc, None);
    args.preset = Some("cautious".into());
    svc.record_quick_setup_inputs(Parameters(args))
        .await
        .unwrap();
    assert_eq!(wait(&svc), Some(600));
    let mut args = inputs(&svc, None);
    args.preset = Some("active".into());
    svc.record_quick_setup_inputs(Parameters(args))
        .await
        .unwrap();
    assert_eq!(wait(&svc), Some(30));
    // An explicit 30 minutes, then a care level: the explicit wait stays.
    svc.record_quick_setup_inputs(Parameters(inputs(&svc, Some(1800))))
        .await
        .unwrap();
    let mut args = inputs(&svc, None);
    args.preset = Some("active".into());
    let v = json(
        svc.record_quick_setup_inputs(Parameters(args))
            .await
            .unwrap(),
    );
    assert_eq!(wait(&svc), Some(1800));
    assert_eq!(v["recorded"]["module_cooldown_seconds"], 1800, "{v}");
    assert!(v.get("module_wait").is_none(), "{v}");
}
