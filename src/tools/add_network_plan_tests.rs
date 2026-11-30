//! record_quick_setup_inputs for an
//! add-network with no setup_plan records the source Safe's packages the new
//! network offers (Starter Kit alone only for a first setup), and an explicit
//! different plan replaces it until anything is deployed or a batch exists.
use super::*;
use crate::onboard::quick_setup::{QuickSetupState, Receipt, Store};
use crate::onboard::setup_plan::{self, SetupPlanInput};

const SIGNER: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";

fn installed(id: &str, chains: &[u64]) -> crate::packages::registry::InstalledPackage {
    let mut v = crate::packages::test_support::demo_manifest(id, None);
    let section = v["chains"]["8453"].take();
    v["chains"] = serde_json::json!({});
    for c in chains {
        v["chains"][c.to_string()] = section.clone();
    }
    v["verification"]["manifest_sig"] = serde_json::json!("");
    crate::packages::registry::InstalledPackage {
        package_id: id.into(),
        version: "test".into(),
        installed_at_unix: 0,
        api_key: None,
        content_hash: None,
        signed_manifest: None,
        manifest: serde_json::from_value(v).unwrap(),
    }
}

fn args(plan: Option<SetupPlanInput>) -> crate::tools::RecordQuickSetupInputsArgs {
    crate::tools::RecordQuickSetupInputsArgs {
        setup_scope: None,
        setup_plan: plan,
        chain: "base".into(),
        signers: vec![SIGNER.into()],
        threshold: 1,
        tier: None,
        preset: None,
        balance_anchor: None,
        allow_debt: None,
        module_cooldown_seconds: Some(120),
        style: None,
    }
}

/// The demo Safe on Ethereum is the source; Base is being added. The
/// references (stubs) say the source Safe is owned by SIGNER.
async fn adding_base(dir: &std::path::Path) -> Service {
    use crate::onboard::rpc_stub_tests_support as rpc;
    let svc = crate::tools::tests::offline_service_with(dir, |s| {
        s.rpc_urls.insert(
            "base".into(),
            crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
        );
    })
    .await;
    for p in [
        installed("dialectic/starter-kit", &[1, 8453]),
        installed("dialectic/eth-only", &[1]),
        installed("dialectic/usd-yield", &[1, 8453]),
    ] {
        svc.inner.packages.install("demo", p).unwrap();
    }
    let source = svc.settings().machines["demo"].safe;
    let mut urls = Vec::new();
    for _ in 0..2 {
        let stub = rpc::state(16, 0x11);
        stub.lock()
            .unwrap()
            .owners
            .insert(source, (vec![SIGNER.parse().unwrap()], 1));
        urls.push(rpc::serve(stub).await);
    }
    crate::onboard::reference_rpc::set_test_references(urls);
    svc
}

async fn add_base(svc: &Service, plan: Option<SetupPlanInput>) -> Result<CallToolResult, McpError> {
    let source = svc.settings().machines["demo"].safe;
    let ctx = svc
        .get_add_chain_context(Parameters(crate::onboard::add_chain_context::Args {
            source_safe: "demo".into(),
            expected_source_safe: source,
            expected_source_chain_id: 1,
            destination_chain: "base".into(),
            destination_safe: None,
            expected_destination_safe: None,
            return_to: crate::onboard::add_chain_context::ReturnTo::ManageNetworks,
        }))
        .await
        .unwrap();
    let ctx: serde_json::Value =
        serde_json::from_str(&ctx.content[0].as_text().unwrap().text).unwrap();
    let mut a = args(plan);
    a.setup_scope = Some(crate::onboard::setup_scope::Scope {
        expected_destination_chain_id: 8453,
        source_safe: Some("demo".into()),
        expected_source_safe: Some(source),
        expected_source_chain_id: Some(1),
        context_revision: Some(ctx["revision"].as_str().unwrap().to_string()),
        return_to: Some(crate::onboard::add_chain_context::ReturnTo::ManageNetworks),
        ..Default::default()
    });
    svc.record_quick_setup_inputs(Parameters(a)).await
}

#[tokio::test]
async fn an_add_network_without_a_plan_records_the_source_packages_base_offers() {
    let dir = tempfile::tempdir().unwrap();
    let svc = adding_base(dir.path()).await;
    let state = svc.settings().state_dir();
    add_base(&svc, None).await.unwrap();
    let plan = setup_plan::load(&state, "base").unwrap().unwrap();
    assert_eq!(
        plan.package_ids,
        [
            crate::onboard::corridor::STARTER_KIT,
            crate::onboard::corridor::BASIC_OPS,
            "dialectic/usd-yield"
        ]
    );
    assert_eq!(
        plan.proposal_transport,
        setup_plan::default_transport("base")
    );
    // Re-recording without a plan keeps the recorded one.
    add_base(&svc, None).await.unwrap();
    assert_eq!(setup_plan::load(&state, "base").unwrap(), Some(plan));
}

#[tokio::test]
async fn before_anything_is_deployed_a_different_plan_replaces_it_and_after_it_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let svc = adding_base(dir.path()).await;
    let state = svc.settings().state_dir();
    add_base(&svc, None).await.unwrap();
    let other = SetupPlanInput {
        package_ids: vec![
            crate::onboard::corridor::STARTER_KIT.into(),
            crate::onboard::corridor::BASIC_OPS.into(),
        ],
        proposal_transport: None,
    };
    let first = SetupPlanInput {
        package_ids: vec![
            crate::onboard::corridor::STARTER_KIT.into(),
            crate::onboard::corridor::BASIC_OPS.into(),
            "dialectic/another".into(),
        ],
        proposal_transport: None,
    };
    add_base(&svc, Some(first.clone())).await.unwrap();
    assert_eq!(
        setup_plan::load(&state, "base").unwrap(),
        Some(first.for_chain("base"))
    );
    add_base(&svc, Some(other.clone())).await.unwrap();
    assert_eq!(
        setup_plan::load(&state, "base").unwrap(),
        Some(other.for_chain("base"))
    );
    assert!(setup_plan::selection_recorded(&state, "base").unwrap());
    // Once the new Safe is deployed, a different plan is refused.
    Store::new(state.join("quick-setup"))
        .put(&Receipt {
            state: QuickSetupState::SafeDeployed,
            chain: "base".into(),
            predicted: None,
            actual: None,
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        })
        .unwrap();
    let back = SetupPlanInput {
        package_ids: vec![
            crate::onboard::corridor::STARTER_KIT.into(),
            crate::onboard::corridor::BASIC_OPS.into(),
            "dialectic/usd-yield".into(),
        ],
        proposal_transport: None,
    };
    let e = add_base(&svc, Some(back)).await.unwrap_err();
    assert!(e.message.contains("different setup plan"), "{e:?}");
    assert_eq!(
        setup_plan::load(&state, "base").unwrap(),
        Some(other.for_chain("base"))
    );
}

/// A first setup (no Safe anywhere yet) keeps Starter Kit's default.
#[tokio::test]
async fn a_first_setup_keeps_the_starter_kit_default() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let mut a = args(None);
    a.chain = "mainnet".into();
    a.setup_scope = Some(crate::tools::tests::fixture_setup_scope(&svc));
    svc.inner
        .packages
        .install("demo", installed("dialectic/usd-yield", &[1]))
        .unwrap();
    svc.record_quick_setup_inputs(Parameters(a)).await.unwrap();
    assert_eq!(
        setup_plan::load(&svc.settings().state_dir(), "mainnet").unwrap(),
        setup_plan::default_for_chain("mainnet")
    );
}
