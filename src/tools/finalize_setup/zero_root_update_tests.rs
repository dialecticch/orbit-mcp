//! A Safe whose first setup finished with no permissions takes the normal update path for its
//! first permission change, end to end: compose, the binding, `next`, Pending changes and finalization.
use super::super::settings_adoption::finalize_tests::{
    World, binding, body, settings, world, write_pointer,
};
use super::super::{PreviousRoot, binding_path};
use super::*;
use crate::chain::ProvidersExt as _;
use crate::onboard::quick_setup::{QuickSetupState, Receipt, Store};
use rmcp::handler::server::wrapper::Parameters;

/// The quick-setup receipts that say `safe`'s first setup finished: its
/// SafeDeployed (naming the Safe) and the owner batch that landed.
fn setup_finished(state: &std::path::Path, safe: alloy::primitives::Address) {
    let store = Store::new(state.join("quick-setup"));
    for (step, actual) in [
        (QuickSetupState::SafeDeployed, Some(safe)),
        (QuickSetupState::BatchProposed, None),
    ] {
        store
            .put(&Receipt {
                state: step,
                chain: "mainnet".into(),
                predicted: None,
                actual,
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
    }
}

/// Route `svc`'s chain reads through a proxy that answers
/// `isModuleEnabled` with `enabled` and forwards everything else to the
/// fixture's chain, the way a Safe whose setup batch landed answers.
async fn module_enabled(svc: &Service, enabled: bool) -> tokio::task::JoinHandle<()> {
    use axum::{Json, Router, routing::post};
    let mut settings = svc.settings();
    let upstream = match &settings.rpc_urls["mainnet"] {
        crate::settings::Endpoints::One(url) => url.clone(),
        other => panic!("one fixture endpoint expected: {other:?}"),
    };
    let client = reqwest::Client::new();
    let app = Router::new().route(
        "/",
        post(move |Json(request): Json<serde_json::Value>| {
            let (client, upstream) = (client.clone(), upstream.clone());
            async move {
                let tx = &request["params"][0];
                let input = tx["input"].as_str().or_else(|| tx["data"].as_str());
                if request["method"] == "eth_call"
                    && input.is_some_and(|i| i.starts_with("0x2d9ad53d"))
                {
                    let word = format!("0x{:064x}", u8::from(enabled));
                    return Json(
                        serde_json::json!({"jsonrpc":"2.0","id":request["id"],"result":word}),
                    );
                }
                let answer = client.post(&upstream).json(&request).send().await.unwrap();
                Json(answer.json::<serde_json::Value>().await.unwrap())
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    settings
        .rpc_urls
        .insert("mainnet".into(), crate::settings::Endpoints::One(url));
    let providers = crate::chain::Providers::from_settings(&settings)
        .await
        .unwrap();
    {
        // The owner page reads through the pipeline's own handles.
        let mut ctx = svc.inner.pipeline.write().unwrap();
        ctx.providers = providers.clone();
        ctx.settings = settings.clone();
    }
    *svc.inner.providers.write().unwrap() = providers;
    *svc.inner.settings.write().unwrap() = settings;
    task
}

fn compose_args(include_requirements: bool) -> crate::tools::ComposeRootArgs {
    serde_json::from_value(serde_json::json!({
        "safe": "demo",
        "add_packages": [{"package_id": crate::onboard::corridor::BASIC_OPS}],
        "include_requirements": include_requirements,
        "probe": false,
    }))
    .unwrap()
}

async fn install_basic_ops(svc: &Service) {
    svc.install_package(Parameters(crate::tools::InstallPackageArgs {
        machine: Some("demo".into()),
        package_id: crate::onboard::corridor::BASIC_OPS.to_string(),
        api_key: Some("k-1".into()),
        accept_issues: Some(true),
        deep_audit: None,
        allow_older_version: None,
    }))
    .await
    .expect("basic-ops installs");
}

/// Every tool a sentence of `next` tells the agent to use; sentences that
/// warn against a tool are not steps.
fn steps(next: &str) -> Vec<&'static str> {
    const TOOLS: &[&str] = &[
        "generate_onboarding_batch",
        "run_quick_setup",
        "propose_onboarding_batch",
        "finalize_root_update",
    ];
    next.split(". ")
        .filter(|s| !s.trim_start().starts_with("Do not"))
        .flat_map(|s| TOOLS.iter().copied().filter(|t| s.contains(t)))
        .collect()
}

/// The binding compose wrote, as JSON.
fn bound(state: &std::path::Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(binding_path(state, "demo")).unwrap()).unwrap()
}

fn root_call_selector() -> String {
    hex::encode(&alloy::primitives::keccak256(b"setAllowedInstrRoot(bytes32)")[..4])
}

/// The owner batch that sets `w`'s next root, as compose_root emits it.
fn root_batch(w: &World) -> serde_json::Value {
    let cfg = w.svc.machine_cfg("demo").unwrap();
    let data = format!("0x{}{}", root_call_selector(), hex::encode(w.next.root()));
    serde_json::json!({"chainId": "1", "transactions": [
        {"to": cfg.module, "data": data, "value": "0"}]})
}

/// compose_root on a completed Safe with a zero root: one reviewed update
/// whose previous root is zero, the root change alone, `next` naming
/// finalize_root_update, and the update shown under Pending changes.
#[tokio::test]
async fn a_completed_setup_with_no_permissions_composes_a_reviewed_update() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, rpc_task) =
        crate::tools::tests::package_tools::paid_compose_service(dir.path()).await;
    let state = svc.settings().state_dir();
    setup_finished(&state, svc.machine_cfg("demo").unwrap().safe);
    let proxy = module_enabled(&svc, true).await;
    install_basic_ops(&svc).await;
    // This module has no wait yet, so the update asks for the owner's
    // choice even with the other requirements left out.
    let asked = svc
        .compose_root(Parameters(compose_args(false)))
        .await
        .unwrap_err();
    assert_eq!(
        asked.data.unwrap()["code"],
        crate::setup::cooldowns::CHOICE_NEEDED
    );
    crate::setup::cooldowns::save(&state, 1, 120).unwrap();
    let result = svc.compose_root(Parameters(compose_args(false))).await;
    let v = body(&result.unwrap_or_else(|e| panic!("compose_root must run: {e}")));
    assert_eq!(v["installation"], false, "setup already ran: {v}");
    assert!(v["reviewed_batch"]["safe_tx_hash"].is_string(), "{v}");
    let next = v["next"].as_str().unwrap();
    assert_eq!(steps(next), vec!["finalize_root_update"], "{next}");
    // The owner's chosen waits, then the root change: no module enable or
    // any other setup call.
    let calls = v["tx_builder_json"]["transactions"].as_array().unwrap();
    assert_eq!(calls.len(), 3, "{calls:?}");
    for (call, setter) in calls.iter().zip([
        "setInstrCooldownDuration(uint256)",
        "setSwapCooldownDuration(uint256)",
    ]) {
        let selector = hex::encode(&alloy::primitives::keccak256(setter.as_bytes())[..4]);
        assert!(
            calls.iter().any(|c| c["data"]
                .as_str()
                .unwrap()
                .trim_start_matches("0x")
                .starts_with(&selector)),
            "{setter} missing: {call}"
        );
    }
    assert!(
        calls[2]["data"]
            .as_str()
            .unwrap()
            .trim_start_matches("0x")
            .starts_with(&root_call_selector()),
        "{calls:?}"
    );
    assert!(!v.to_string().contains("enableModule"), "{v}");
    // Bound as an update whose previous root is zero, not as a first setup.
    let b = bound(&state);
    assert_eq!(b["previous"]["root"], format!("{:?}", B256::ZERO), "{b}");
    assert_eq!(b["previous"]["source"], "", "{b}");
    assert!(!crate::onboard::zero_root_update::initial_binding_present(
        &state, "demo"
    ));
    // The owner page's Pending changes has it.
    assert!(svc.zero_root_update_pending("demo"));
    let handoff = svc.pending_root_update_handoff("demo").expect("shown");
    assert_eq!(handoff["state"], "waiting");
    assert_eq!(handoff["reviewed_batch"], v["reviewed_batch"]);
    // A setup batch is refused while it waits, before anything is planned.
    let e = svc
        .generate_onboarding_batch(Parameters(
            serde_json::from_value(serde_json::json!({"safe": "demo"})).unwrap(),
        ))
        .await
        .unwrap_err();
    rpc_task.abort();
    proxy.abort();
    assert_eq!(e.data.unwrap()["code"], "root_update_waiting");
    assert_eq!(bound(&state), b, "the waiting update is untouched");
}

/// A brand-new Safe (setup not complete) still installs its first root
/// through the one onboarding batch, and nothing is bound by compose.
#[tokio::test]
async fn a_brand_new_safe_still_takes_the_onboarding_path() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, rpc_task) =
        crate::tools::tests::package_tools::paid_compose_service(dir.path()).await;
    let proxy = module_enabled(&svc, true).await;
    install_basic_ops(&svc).await;
    let result = svc.compose_root(Parameters(compose_args(false))).await;
    rpc_task.abort();
    proxy.abort();
    let v = body(&result.unwrap_or_else(|e| panic!("compose_root must run: {e}")));
    assert_eq!(v["installation"], true, "{v}");
    assert!(v["reviewed_batch"].is_null(), "{v}");
    assert!(v["tx_builder_json"].is_null(), "{v}");
    assert_eq!(
        steps(v["next"].as_str().unwrap()),
        vec!["generate_onboarding_batch"],
        "{v}"
    );
    assert!(!binding_path(&svc.settings().state_dir(), "demo").exists());
    assert!(!svc.zero_root_update_pending("demo"));
}

/// The chain's receipts belong to ANOTHER Safe (two Safes on one
/// chain, `second` finished, `demo` never set up): `demo` still takes the
/// onboarding path, even with its module reading as enabled.
#[tokio::test]
async fn another_safes_finished_setup_never_makes_this_one_an_update() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, rpc_task) =
        crate::tools::tests::package_tools::paid_compose_service(dir.path()).await;
    let state = svc.settings().state_dir();
    let second = svc.machine_cfg("second").unwrap().safe;
    assert_ne!(second, svc.machine_cfg("demo").unwrap().safe);
    setup_finished(&state, second);
    let proxy = module_enabled(&svc, true).await;
    install_basic_ops(&svc).await;
    let result = svc.compose_root(Parameters(compose_args(false))).await;
    rpc_task.abort();
    proxy.abort();
    let v = body(&result.unwrap_or_else(|e| panic!("compose_root must run: {e}")));
    assert_eq!(v["installation"], true, "{v}");
    assert!(v["reviewed_batch"].is_null(), "{v}");
    assert_eq!(
        steps(v["next"].as_str().unwrap()),
        vec!["generate_onboarding_batch"],
        "{v}"
    );
    assert!(!binding_path(&state, "demo").exists());
}

/// This Safe's own receipts, but the module does not read as
/// enabled: the onboarding path, which plans the enable.
#[tokio::test]
async fn a_module_not_enabled_keeps_the_onboarding_path() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, rpc_task) =
        crate::tools::tests::package_tools::paid_compose_service(dir.path()).await;
    let state = svc.settings().state_dir();
    setup_finished(&state, svc.machine_cfg("demo").unwrap().safe);
    let proxy = module_enabled(&svc, false).await;
    install_basic_ops(&svc).await;
    let result = svc.compose_root(Parameters(compose_args(false))).await;
    rpc_task.abort();
    proxy.abort();
    let v = body(&result.unwrap_or_else(|e| panic!("compose_root must run: {e}")));
    assert_eq!(v["installation"], true, "{v}");
    assert!(!binding_path(&state, "demo").exists());
}

/// An update from zero for `w`'s unrooted `demo` Safe, with settings.
async fn update_from_zero(w: &World) -> super::super::Binding {
    let mut b = binding(w, Some(settings(w, false)), false).await;
    b.previous = Some(PreviousRoot::none_yet());
    b
}

/// finalize_root_update accepts previous = zero: pending while the root is
/// still zero, then activated once the reviewed root is live, with the
/// signed settings adopted and the first rootfile configured.
#[tokio::test]
async fn finalize_root_update_accepts_an_update_from_zero() {
    let w = world(false).await;
    let b = update_from_zero(&w).await;
    write_pointer(&w, &b);
    let config_before = std::fs::read_to_string(w.state.join("config.toml")).unwrap();
    // Not executed: still pending, nothing changes.
    let pending = w
        .svc
        .finalize_reviewed_root_update("demo")
        .await
        .unwrap_err();
    assert!(pending.message.contains("pending"), "{}", pending.message);
    assert_eq!(
        std::fs::read_to_string(w.state.join("config.toml")).unwrap(),
        config_before
    );
    assert!(w.svc.zero_root_update_pending("demo"));
    // Executed.
    *w.live.lock().unwrap() = w.next.root();
    let done = body(&w.svc.finalize_reviewed_root_update("demo").await.unwrap());
    assert_eq!(done["finalization"]["finalized"], true, "{done}");
    assert_eq!(done["finalization"]["config_changed"], true, "{done}");
    assert_eq!(
        done["settings_adoption"][0]["outcome"], "adopted",
        "#134 runs here too: {done}"
    );
    assert_eq!(w.svc.libraries()["demo"].root(), w.next.root());
    let config = std::fs::read_to_string(w.state.join("config.toml")).unwrap();
    assert!(
        config.contains(&format!("rootfile = \"local:{}\"", b.rootfile.display())),
        "{config}"
    );
    assert!(!w.svc.zero_root_update_pending("demo"));
}

/// Zero is accepted only in its exact empty form, and no rootfile may be
/// configured before an update from zero activates.
#[tokio::test]
async fn a_zero_previous_root_is_accepted_only_in_its_exact_form() {
    let w = world(false).await;
    let mut b = update_from_zero(&w).await;
    b.previous.as_mut().unwrap().source = "local:/elsewhere.toml".into();
    write_pointer(&w, &b);
    *w.live.lock().unwrap() = w.next.root();
    let e = w
        .svc
        .finalize_reviewed_root_update("demo")
        .await
        .unwrap_err();
    assert!(e.message.contains("invalid previous root"), "{}", e.message);
    // A rootfile configured after review: refused, never replaced.
    let w = world(true).await;
    write_pointer(&w, &update_from_zero(&w).await);
    *w.live.lock().unwrap() = w.next.root();
    let e = w
        .svc
        .finalize_reviewed_root_update("demo")
        .await
        .unwrap_err();
    assert!(e.message.contains("differs"), "{}", e.message);
}

/// A first-setup binding never replaces a waiting update from zero.
#[tokio::test]
async fn a_first_setup_binding_never_replaces_a_waiting_update() {
    let w = world(false).await;
    let b = update_from_zero(&w).await;
    write_pointer(&w, &b);
    let before = std::fs::read(binding_path(&w.state, "demo")).unwrap();
    let e = w
        .svc
        .bind_initial_setup_batch("demo", &w.next_path, w.next.root(), &root_batch(&w), false)
        .await
        .unwrap_err();
    assert_eq!(
        e.data.as_ref().map(|d| &d["code"]),
        Some(&serde_json::json!("root_update_waiting")),
        "{}",
        e.message
    );
    assert_eq!(
        std::fs::read(binding_path(&w.state, "demo")).unwrap(),
        before
    );
}

/// End to end: get_onboarding_status names the waiting update
/// under `batch_prerequisites.root_update` with the live root still zero,
/// and its `next` is the update path, not the first-setup path.
#[tokio::test]
async fn onboarding_status_shows_the_waiting_update_from_zero() {
    let w = world(false).await;
    let batch = root_batch(&w);
    let id = w
        .svc
        .bind_initial_setup_batch("demo", &w.next_path, w.next.root(), &batch, true)
        .await
        .unwrap();
    let response = serde_json::json!({
        "reviewed_batch": id,
        "primary_action": {"label": "Review", "url": "https://app.safe.global/x"},
        "tx_builder_json": batch,
    });
    w.svc
        .save_reviewed_setup_artifact("demo", &response.to_string())
        .unwrap();
    let v = body(
        &w.svc
            .get_onboarding_status(Parameters(
                serde_json::from_value(serde_json::json!({"safe": "demo"})).unwrap(),
            ))
            .await
            .unwrap(),
    );
    let cfg = w.svc.machine_cfg("demo").unwrap();
    assert_eq!(
        w.svc.status_update_view("demo", &cfg, Some(B256::ZERO)),
        (true, true)
    );
    let prereq = &v["batch_prerequisites"];
    assert_eq!(prereq["root_update"]["state"], "waiting", "{v}");
    assert_eq!(prereq["root_update"]["reviewed_batch"], id, "{v}");
    assert_eq!(prereq["can_generate"], false, "{v}");
    for next in [&v["next"], &prereq["next"]] {
        let next = next.as_str().unwrap();
        assert!(
            !crate::onboard::root_update::names_first_setup_path(next),
            "{next}"
        );
        assert!(next.contains("finalize_root_update"), "{next}");
    }
}

/// A binding that exists but cannot be read counts as a waiting
/// update, so the setup-batch gate fails closed like its sibling.
#[tokio::test]
async fn an_unreadable_binding_fails_closed() {
    let w = world(false).await;
    let path = binding_path(&w.state, "demo");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"{").unwrap();
    assert!(w.svc.zero_root_update_pending("demo"));
    assert!(w.svc.refuse_setup_batch_while_update_waits("demo").is_err());
    assert!(crate::onboard::zero_root_update::initial_binding_present(
        &w.state, "demo"
    ));
}

/// A zero-root Safe with an unreadable binding: the status view
/// never claims setup is complete or that an update waits on that evidence.
#[tokio::test]
async fn status_never_claims_setup_complete_from_an_unreadable_binding() {
    let w = world(false).await;
    let path = binding_path(&w.state, "demo");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"{").unwrap();
    assert!(!w.svc.zero_root_update_known_pending("demo"));
    // The view status_override is given: neither "setup done" nor "an
    // update applies" on that evidence, so the first-setup text is kept.
    let cfg = w.svc.machine_cfg("demo").unwrap();
    assert_eq!(
        w.svc.status_update_view("demo", &cfg, Some(B256::ZERO)),
        (false, false)
    );
    let v = body(
        &w.svc
            .get_onboarding_status(Parameters(
                serde_json::from_value(serde_json::json!({"safe": "demo"})).unwrap(),
            ))
            .await
            .unwrap(),
    );
    let prereq = &v["batch_prerequisites"];
    assert!(prereq["root_update"].is_null(), "{v}");
    for next in [&v["next"], &prereq["next"]] {
        let next = next.as_str().unwrap_or_default();
        assert!(!next.contains("first setup is complete"), "{next}");
        assert!(
            !next.contains("permission update from compose_root is waiting"),
            "{next}"
        );
    }
}

/// The owner page drafts the first permissions of a Safe whose setup finished with none, the
/// same way the agent does: prepared through compose, not refused as "added through setup".
/// The draft is basic-ops as a permission change.
async fn page_prepares_first_permissions(enabled: bool) -> McpError {
    page_prepares(true, true, enabled).await
}

/// The owner page prepares basic-ops as a permission change on a Safe with a
/// zero live root, before or after its first setup. Without a mandate the
/// package is made one that needs it.
async fn page_prepares(mandate: bool, finished: bool, enabled: bool) -> McpError {
    // Checkout files refuse a symlinked state path (macOS's /var).
    let dir = tempfile::Builder::new()
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    let (svc, rpc_task) = if mandate {
        crate::tools::tests::package_tools::paid_compose_service(dir.path()).await
    } else {
        let kit = crate::tools::tests::package_tools::corridor_compose_kit(dir.path()).await;
        // Without its declared directions basic-ops is an undeclared venue,
        // which needs a mandate.
        let path = dir.path().join("catalog.json");
        let mut catalog: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for p in catalog["packages"].as_array_mut().unwrap() {
            if p["package_id"] == crate::onboard::corridor::BASIC_OPS {
                p.as_object_mut().unwrap().remove("directions");
                crate::packages::test_support::sign_manifest(
                    p,
                    crate::packages::test_support::VECTORS_KEY,
                );
            }
        }
        std::fs::write(&path, catalog.to_string()).unwrap();
        kit
    };
    let state = svc.settings().state_dir();
    let cfg = svc.machine_cfg("demo").unwrap();
    if finished {
        setup_finished(&state, cfg.safe);
    }
    let proxy = module_enabled(&svc, enabled).await;
    install_basic_ops(&svc).await;
    crate::setup::cooldowns::save(&state, 1, 120).unwrap();
    let scope = crate::owner::checkout_drafts::Scope {
        safe: "demo".into(),
        expected_safe: cfg.safe,
        expected_chain_id: 1,
        module: cfg.module,
    };
    let draft = crate::owner::checkout_drafts::add(
        &svc.pipeline(),
        &scope,
        0,
        crate::owner::checkout_drafts::Intent::PermissionRoot {
            gas_top_up_revision: None,
            erc20_allowlist_revision: None,
            package_ids: vec![crate::onboard::corridor::BASIC_OPS.to_string()],
            perp_market_revision: None,
            module_cooldown_seconds: None,
            remove_package_ids: None,
            update: None,
            confirm_positions_with_value: None,
            confirm_changed_positions: None,
        },
    )
    .expect("the page stages the change");
    let result = svc
        .prepare_checkout(Parameters(crate::tools::checkout_tools::PrepareArgs {
            scope,
            revision: draft.revision,
            digest: draft.digest,
        }))
        .await;
    rpc_task.abort();
    proxy.abort();
    // The fixture chain has no Safe owners for the module-settings read
    // that follows the gate, so preparation stops there; what matters is
    // that it got past the gate (the not-enabled case shows the gate runs).
    result.expect_err("the fixture has no fork to simulate on")
}

#[tokio::test]
async fn the_page_drafts_first_permissions_after_a_setup_with_none() {
    let e = page_prepares_first_permissions(true).await;
    let code = e.data.as_ref().map(|d| d["code"].clone());
    assert_ne!(
        code,
        Some(serde_json::json!("first_selection_through_setup")),
        "{e:?}"
    );
    assert_ne!(
        code,
        Some(serde_json::json!("initial_setup_unfinished")),
        "{e:?}"
    );
    assert!(!e.message.contains("added through setup"), "{}", e.message);
}

#[tokio::test]
async fn a_safe_still_in_first_setup_keeps_the_refusal() {
    let e = page_prepares_first_permissions(false).await;
    assert_eq!(
        e.data.unwrap()["code"],
        "first_selection_through_setup",
        "a module not enabled is not an update from zero"
    );
}

/// On a Safe still in its first setup, Pending changes names the unfinished
/// setup before the missing mandate: the mandate comes later in that setup.
#[tokio::test]
async fn a_new_safe_names_the_unfinished_setup_before_the_mandate() {
    let e = page_prepares(false, false, false).await;
    assert_eq!(e.data.unwrap()["code"], "initial_setup_unfinished");
}

/// A Safe whose setup finished with no permissions makes an update from
/// zero, so a missing mandate is the answer there.
#[tokio::test]
async fn a_finished_setup_without_a_mandate_is_asked_for_one() {
    let e = page_prepares(false, true, true).await;
    assert_eq!(e.data.unwrap()["code"], "mandate_required");
}

/// The setup that replaces a superseded one is bound at the same Safe nonce, so approving it
/// cancels the old one (the sentence `get_reviewed_batch_status` gives for a superseded review relies on it).
#[tokio::test]
async fn the_new_setup_takes_the_superseded_setups_nonce() {
    let w = world(false).await;
    let cfg = w.svc.machine_cfg("demo").unwrap();
    let first = root_batch(&w);
    let old = w
        .svc
        .bind_initial_setup_batch("demo", &w.next_path, w.next.root(), &first, false)
        .await
        .unwrap();
    let old_digest: alloy::primitives::B256 =
        serde_json::from_value(old["safe_tx_hash"].clone()).unwrap();
    // The replacement's module is the machine's module here (the re-plan
    // rewrites the config to the new one before it is bound).
    let marked =
        super::super::mark_reviews_superseded(&w.state, "demo", cfg.module, cfg.module).unwrap();
    assert_eq!(marked, vec![old_digest]);
    let marker = super::super::read_superseded(&w.state, "demo", old_digest).unwrap();
    // The replacing setup: different calls, so a different transaction.
    let mut second = first.clone();
    second["transactions"].as_array_mut().unwrap().insert(
        0,
        serde_json::json!({"to": cfg.safe, "data": "0x", "value": "0"}),
    );
    let new = w
        .svc
        .bind_initial_setup_batch("demo", &w.next_path, w.next.root(), &second, false)
        .await
        .unwrap();
    assert_ne!(new["safe_tx_hash"], old["safe_tx_hash"]);
    let b: super::super::Binding =
        serde_json::from_slice(&std::fs::read(binding_path(&w.state, "demo")).unwrap()).unwrap();
    assert_eq!(b.preimage.nonce, marker.reviewed_nonce);
    // The status of the old review says "cancels" only
    // because this replacement is bound at its nonce.
    assert_eq!(
        super::super::replacement_nonce(&w.state, &marker),
        Some(marker.reviewed_nonce)
    );
    assert_eq!(
        super::super::superseded_sentence(
            marker.reviewed_nonce,
            Some(b.preimage.nonce),
            super::super::replacement_nonce(&w.state, &marker)
        ),
        super::super::REVIEW_SUPERSEDED
    );
}
