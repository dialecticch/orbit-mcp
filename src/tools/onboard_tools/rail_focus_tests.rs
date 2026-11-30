//! In a finished multi-chain workspace (one Safe address on Base, Ethereum and HyperEVM), each
//! Safe's chat rail is about THAT Safe: its own chain, its own Safe app links, and its own stage list.

use super::*;
use crate::onboard::linear::{self, RailStep};

const SAFE: &str = "0x1111111111111111111111111111111111111111";
const MODULE: &str = "0x2222222222222222222222222222222222222222";
const WORKSPACE: [(&str, &str, &str); 3] = [
    ("base-safe", "base", "base"),
    ("mainnet-safe", "mainnet", "eth"),
    ("hyperevm-safe", "hyperevm", "hyper-evm"),
];

async fn workspace(dir: &std::path::Path) -> (Service, Settings) {
    let svc = crate::tools::tests::offline_service_with(dir, |settings| {
        settings.machines.clear();
        for (name, chain, _) in WORKSPACE {
            settings.rpc_urls.insert(
                chain.into(),
                crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
            );
            let mut cfg: crate::settings::MachineConfig = toml::from_str(&format!(
                "chain = \"{chain}\"\nsafe = \"{SAFE}\"\nmodule = \"{MODULE}\"\n"
            ))
            .unwrap();
            cfg.default_context = chain == "base";
            settings.machines.insert(name.into(), cfg);
        }
    })
    .await;
    crate::onboard::surface::record(dir, crate::onboard::surface::Surface::Chat).unwrap();
    crate::onboard::surface::record_chain(dir, "base").unwrap();
    std::fs::create_dir_all(dir.join("keystore")).unwrap();
    std::fs::write(dir.join("keystore").join("operator.json"), b"{}").unwrap();
    let settings = svc.settings();
    (svc, settings)
}

/// The status body for `name`, with its stage list reporting the owner batch as `batch`
/// (and `feed_live` active).
fn status_body(name: &str, batch: &str) -> serde_json::Value {
    serde_json::json!({
        "safe": name,
        "stages": [
            {"stage": "packages_ready", "state": "done"},
            {"stage": "feed_live", "state": "active"},
            {"stage": "batch_executed", "state": batch},
        ],
    })
}

async fn facts_for(
    svc: &Service,
    settings: &Settings,
    body: &serde_json::Value,
    explicit_chain: Option<&str>,
) -> linear::LinearFacts {
    let store = crate::onboard::quick_setup::Store::new(settings.state_dir().join("quick-setup"));
    let named = body["safe"]
        .as_str()
        .and_then(|name| settings.machines.get_key_value(name))
        .map(|(name, cfg)| (name.as_str(), cfg.chain.as_str()));
    let (chain, source) = linear::rail_focus(explicit_chain, None, named);
    svc.linear_facts(
        settings,
        &store,
        body,
        Some(crate::onboard::surface::Surface::Chat),
        chain.as_deref(),
        source.as_deref(),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn each_finished_safe_gets_its_own_chain_and_no_owner_step() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, settings) = workspace(dir.path()).await;
    for (name, chain, _) in WORKSPACE {
        let facts = facts_for(&svc, &settings, &status_body(name, "done"), None).await;
        assert_eq!(facts.chain, chain, "{name}");
        assert_eq!(facts.safe, Some(SAFE.parse().unwrap()), "{name}");
        assert!(facts.add_chain_from.is_none(), "{name}");
        assert!(facts.batch_executed, "{name}: the stage list says done");
        let step = linear::chat_next(&facts).step;
        assert!(
            !matches!(
                step,
                RailStep::OwnerExecute
                    | RailStep::ProposeBatch
                    | RailStep::Proposer
                    | RailStep::ComposeCorridor
                    | RailStep::InstallCorridorPackages
                    | RailStep::Deploy
                    | RailStep::CollectInputs
                    | RailStep::RpcChoice
            ),
            "{name}: a finished Safe was sent back to {step:?}"
        );
        let mut body = status_body(name, "done");
        linear::apply_chat_rail(&mut body, &facts);
        assert_ne!(body["current_stage_id"], "owner_execute", "{name}: {body}");
        assert_ne!(body["summary"], "Next: you approve the setup.", "{name}");
        assert!(
            !body["next"]
                .as_str()
                .unwrap_or_default()
                .contains("app.safe.global"),
            "{name}: {body}"
        );
    }
}

#[tokio::test]
async fn each_waiting_safe_links_its_own_chain() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, settings) = workspace(dir.path()).await;
    for (name, chain, prefix) in WORKSPACE {
        let facts = facts_for(&svc, &settings, &status_body(name, "pending"), None).await;
        assert_eq!(facts.chain, chain, "{name}");
        assert!(!facts.batch_executed, "{name}");
        let next = linear::owner_execute_next(&facts);
        assert!(
            next.contains(&format!("safe={prefix}:{SAFE}")),
            "{name}: {next}"
        );
        if chain != "base" {
            assert!(!next.contains("safe=base:"), "{name}: {next}");
        }
    }
}

#[tokio::test]
async fn another_safes_stage_list_never_finishes_this_rail() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, settings) = workspace(dir.path()).await;
    // The status is about the Base Safe, but the rail was asked for HyperEVM
    // explicitly: Base's stages say nothing about the HyperEVM Safe.
    let facts = facts_for(
        &svc,
        &settings,
        &status_body("base-safe", "done"),
        Some("hyperevm"),
    )
    .await;
    assert_eq!(facts.chain, "hyperevm");
    assert!(!facts.batch_executed);
}
