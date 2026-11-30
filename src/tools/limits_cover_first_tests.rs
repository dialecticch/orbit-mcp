//! Under a signed G1 document, a Safe the document does not name gets no setup batch.

use super::*;
use crate::tools::GenerateOnboardingBatchArgs;
use crate::tools::tests::{offline_service, offline_service_with};
use crate::tools::write_tools::{PresentBatchForSigningArgs, ProposeOnboardingBatchArgs};
use rmcp::handler::server::wrapper::Parameters;

/// A signed document that names some other Safe (activation would refuse it with `demo` configured).
fn g1_without_demo(svc: &Service) {
    let path = svc.pipeline().mandates.global_mandate_path().to_path_buf();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"other\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
         [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n",
    )
    .unwrap();
    assert!(svc.pipeline().mandates.active_global().is_some());
}

fn assert_limits_first(e: &McpError) {
    let data = e.data.as_ref().expect("typed refusal");
    assert_eq!(data["code"], "limits_cover_new_safe_first", "{}", e.message);
    let next = data["next"].as_str().unwrap_or_default();
    for part in [
        "run_quick_setup",
        "propose_global_mandate {carry_over:true}",
        "owner page or from chat",
    ] {
        assert!(next.contains(part), "{part}: {next}");
    }
    assert!(
        e.message
            .contains("Sign limits that include the new wallet"),
        "{}",
        e.message
    );
}

#[tokio::test]
async fn setup_batches_wait_for_limits_that_name_the_safe() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    g1_without_demo(&svc);
    let e = svc
        .generate_onboarding_batch(Parameters(GenerateOnboardingBatchArgs {
            machine: Some("demo".into()),
            accept_suspect_routes: None,
            bridge_loss_cap_bps: None,
        }))
        .await
        .unwrap_err();
    assert_limits_first(&e);
    let e = svc
        .present_batch_for_signing(Parameters(PresentBatchForSigningArgs {
            machine: Some("demo".into()),
        }))
        .await
        .unwrap_err();
    assert_limits_first(&e);
    let e = svc
        .propose_onboarding_batch(Parameters(ProposeOnboardingBatchArgs {
            machine: Some("demo".into()),
        }))
        .await
        .unwrap_err();
    assert_limits_first(&e);
    // No setup record was written, so the fleet stays on one schema.
    assert!(crate::onboard::root_update::setup_record_absent(
        &svc.settings().state_dir(),
        "demo"
    ));
}

/// First setup with no G1 document is unaffected.
#[tokio::test]
async fn no_g1_document_no_guard() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let e = svc
        .generate_onboarding_batch(Parameters(GenerateOnboardingBatchArgs {
            machine: Some("demo".into()),
            accept_suspect_routes: None,
            bridge_loss_cap_bps: None,
        }))
        .await
        .err();
    assert!(
        e.as_ref()
            .and_then(|e| e.data.as_ref())
            .is_none_or(|d| d["code"] != "limits_cover_new_safe_first"),
        "{e:?}"
    );
    // The call went past the guard to the module checks.
    assert!(
        e.as_ref().is_none_or(|e| !e
            .message
            .contains("Sign limits that include the new wallet")),
        "{e:?}"
    );
}

/// A document that names the Safe lets its setup through.
#[tokio::test]
async fn limits_naming_the_safe_let_its_setup_through() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let path = svc.pipeline().mandates.global_mandate_path().to_path_buf();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"demo\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
         [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n",
    )
    .unwrap();
    assert!(svc.refuse_setup_before_limits_cover("demo").is_ok());
}

/// The demo Safe's config under another key.
fn add_machine(settings: &mut crate::settings::Settings, key: &str) {
    let demo = settings.machines.get("demo").unwrap().clone();
    settings.machines.insert(key.to_string(), demo);
}

fn write_g1(svc: &Service, safes: &[&str]) {
    let path = svc.pipeline().mandates.global_mandate_path().to_path_buf();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let list = safes
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(", ");
    std::fs::write(
        &path,
        format!(
            "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [{list}]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
             [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n"
        ),
    )
    .unwrap();
    assert!(svc.pipeline().mandates.active_global().is_some());
}

const UPPER: &str = "0xABCDEF0000000000000000000000000000000001";
const LOWER: &str = "0xabcdef0000000000000000000000000000000001";

/// A document naming the Safe by address in another letter case still names it,
/// through the registry's canonical rename (one configured key matches), and the schema agrees.
#[tokio::test]
async fn limits_naming_the_safe_by_address_in_another_case_let_it_through() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service_with(dir.path(), |s| add_machine(s, LOWER)).await;
    write_g1(&svc, &["demo", UPPER]);
    assert!(svc.refuse_setup_before_limits_cover(LOWER).is_ok());
    assert_eq!(
        svc.pipeline().mandates.schema_state(),
        crate::policy::g1_runtime::SchemaState::Global
    );
}

/// Two configured keys that are the same address in different letter case: limits naming one
/// do not let the other's setup through.
#[tokio::test]
async fn limits_naming_one_colliding_key_do_not_let_the_other_through() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service_with(dir.path(), |s| {
        add_machine(s, UPPER);
        add_machine(s, LOWER);
    })
    .await;
    write_g1(&svc, &["demo", UPPER]);
    assert!(svc.refuse_setup_before_limits_cover(UPPER).is_ok());
    assert_limits_first(&svc.refuse_setup_before_limits_cover(LOWER).unwrap_err());
}

/// On add-network, the waiting limits draft that adds this Safe (one carry-over keeping the
/// signed rules) is named in the refusal so the page signs it. A draft that changes the rules,
/// or doesn't name this Safe, is never named.
#[tokio::test]
async fn the_refusal_names_the_one_waiting_carry_over_for_this_safe() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    g1_without_demo(&svc);
    let cfg = svc.settings().machines["demo"].clone();
    let doc = |per_tx: &str, safes: &str| {
        format!(
            "[mandate]\nschema = \"g1\"\nversion = 2\nsafes = [{safes}]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"{per_tx}\"\ndaily_deployment = \"2000\"\n\
             [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n\
             [overlay_scope]\nversion = 1\n\
             [overlay_scope.safes.demo]\nchain = \"{}\"\nchain_id = {}\nsafe = \"{:#x}\"\n",
            crate::kit_chain::canonicalize(&cfg.chain),
            crate::chain::chain_id_for(&cfg.chain).unwrap(),
            cfg.safe,
        )
    };
    let insert = |id: &str, toml: String| {
        let now = chrono::Utc::now().timestamp();
        svc.pipeline()
            .indexer
            .lock()
            .unwrap()
            .insert_scoped_proposal(
                &crate::indexer::MandateProposal {
                    id: id.into(),
                    machine: crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY.into(),
                    mandate_toml: toml,
                    diff_json: "[]".into(),
                    created_unix: now,
                    expires_unix: now + 3600,
                    status: "pending".into(),
                },
                "agent_mcp",
                "[]",
            )
            .unwrap();
    };
    let refused = |svc: &Service| svc.refuse_setup_before_limits_cover("demo").unwrap_err();
    // Nothing waiting: no id.
    assert!(refused(&svc).data.unwrap()["limits_proposal_id"].is_null());
    // A waiting draft that changes the rules: not named.
    insert("gp_rules", doc("900", "\"other\", \"demo\""));
    let e = refused(&svc);
    assert!(e.data.unwrap()["limits_proposal_id"].is_null());
    // The carry-over (same rules, adds demo) supersedes it and is named.
    insert("gp_carry", doc("500", "\"other\", \"demo\""));
    let e = refused(&svc);
    assert_limits_first(&e);
    let data = e.data.unwrap();
    assert_eq!(data["limits_proposal_id"], "gp_carry", "{data}");
    assert_eq!(data["limits_ready"], true);
}
