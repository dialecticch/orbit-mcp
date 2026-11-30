#![cfg(feature = "write")]
//! Opt-in real pipeline test. A controller prepares disposable, identity-pinned
//! WALLED fork profiles and real roots/G1 activation. This test never submits a
//! transaction to the source endpoint or fabricates SimulationResult/ActionFacts.
use alloy::{
    primitives::{Address, U256},
    providers::Provider,
};
use orbit_mcp::chain::ProvidersExt as _;
use orbit_mcp::{
    chain::{
        Providers,
        module::{IERC20, IMakinaXModule, IOracleRegistry},
    },
    indexer::IndexerStore,
    instructions::InstructionLibrary,
    pipeline::{self, PipelineCtx},
    policy::{FileStaleness, MandateRegistry, StaticSeverity},
    safety::AuditLog,
    settings::Settings,
    writes::{self, CallSpec, ExecTarget, ForkManager, SimBackend, SimReceiptStore},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    config: PathBuf,
    state: PathBuf,
    global_mandate: PathBuf,
    root_sha256: String,
    machine: String,
    operator: Address,
    chain_id: u64,
    anchor_block: u64,
    anchor_hash: String,
    call: CallSpec,
    token: Address,
    token_decimals: u8,
    expected_outflow: String,
    expected_usd_price: Option<String>,
    expected_usd_notional: Option<String>,
    expected_verdict: String,
    expected_rule: Option<String>,
}
fn private_path(p: &std::path::Path) {
    let resolved = p.canonicalize().expect("fixture path exists");
    assert!(
        resolved.starts_with("/private/tmp") || resolved.starts_with("/tmp"),
        "disposable fixture required"
    );
}
fn loopback(raw: &str) {
    let u = reqwest::Url::parse(raw).unwrap();
    assert_eq!(u.scheme(), "http");
    assert!(
        u.host_str()
            .and_then(|h| h.parse::<std::net::IpAddr>().ok())
            .is_some_and(|ip| ip.is_loopback())
    );
    assert!(u.username().is_empty() && u.password().is_none());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires frozen candidate and controller-prepared disposable WALLED/G1 profiles; no public RPC fallback"]
async fn measured_operational_outflows_reach_real_g1() {
    use sha2::{Digest, Sha256};
    let path = PathBuf::from(
        std::env::var("ORBIT_OPERATIONAL_CASES").expect("explicit private case manifest required"),
    );
    private_path(&path);
    let cases: Vec<Case> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let expected: BTreeSet<_> = [
        "erc20_at_cap",
        "erc20_over_cap",
        "native_fixed",
        "hyper_non_dollar_at_cap",
        "hyper_over_cap",
        "investment_unpriced",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(
        cases.iter().map(|c| c.id.clone()).collect::<BTreeSet<_>>(),
        expected
    );
    assert_eq!(cases.len(), expected.len());
    for case in cases {
        private_path(&case.config);
        private_path(&case.state);
        private_path(&case.global_mandate);
        let mut settings: Settings =
            toml::from_str(&std::fs::read_to_string(&case.config).unwrap()).unwrap();
        settings.state_dir = Some(case.state.clone());
        settings.config_path = Some(case.config.clone());
        assert_eq!(settings.machines.len(), 1, "one isolated case profile");
        for endpoint in settings.rpc_urls.values().flat_map(|v| v.list()) {
            loopback(&endpoint);
        }
        for endpoint in settings.dev_rpc_urls.values() {
            loopback(endpoint);
        }
        private_path(&settings.mcp.position_index_db);
        if let Some(path) = &settings.mcp.staleness_file {
            private_path(path);
        }
        assert!(settings.rpc_urls.values().any(|v| !v.list().is_empty()));
        let cfg = settings.machines[&case.machine].clone();
        let root = cfg.rootfile.as_ref().unwrap();
        let orbit_mcp::settings::RootfileSource::Local(root_path) = root else {
            panic!("local root required")
        };
        private_path(root_path);
        assert_eq!(
            format!("{:x}", Sha256::digest(std::fs::read(root_path).unwrap())),
            case.root_sha256
        );
        let lib = InstructionLibrary::load(root).await.unwrap();
        assert!(
            matches!(case.call, CallSpec::Harvest { .. }),
            "transfers/gas/deposit stay HARVEST"
        );
        let built = writes::build::build_call(&cfg, &lib, &case.call).unwrap();
        assert!(
            !built.has_real_accounting,
            "HARVEST cannot invent position accounting"
        );
        assert!(
            built.affected_tokens.contains(&case.token),
            "required token not observed: {}",
            case.id
        );
        // Use persisted package metadata for HARVEST direction, as production startup does.
        let packages = orbit_mcp::packages::registry::PackageRegistry::new(settings.registry_dir());
        let installed = packages.list(&case.machine).unwrap();
        assert!(!installed.is_empty(), "fixture direction metadata required");
        let machine_provenance =
            orbit_mcp::packages::provenance::build(case.chain_id, &lib.position_ids(), &installed);
        let mut provenance = orbit_mcp::packages::provenance::ProvenanceMap::new();
        provenance.insert(case.machine.clone(), machine_provenance);
        let mut libraries = BTreeMap::new();
        libraries.insert(case.machine.clone(), lib);
        // Ephemeral receipts/audit; fixture indexer and global mandate supply
        // real prepared policy state, not per-test injected ActionFacts.
        let scratch = tempfile::tempdir().unwrap();
        let indexer = Arc::new(Mutex::new(
            IndexerStore::open(&settings.mcp.position_index_db).unwrap(),
        ));
        let mandates = Arc::new(MandateRegistry::new(&settings));
        assert_eq!(
            mandates.global_mandate_path().canonicalize().unwrap(),
            case.global_mandate.canonicalize().unwrap(),
            "fixture mandate must reside in its isolated state directory"
        );
        assert!(
            mandates.active_global().is_some(),
            "valid activated G1 required"
        );
        let ctx = PipelineCtx {
            setup_cache: Arc::new(orbit_mcp::setup::cache::VerificationCache::new()),
            send_lock: Arc::new(tokio::sync::Mutex::new(())),
            send_gate: orbit_mcp::writes::send_gate::SendGate::at(
                tempfile::tempdir().unwrap().keep().join("send.lock"),
            ),
            orbit_hook: std::sync::Arc::new(orbit_mcp::orbit_hook::OrbitHook::default()),
            providers: Providers::from_settings(&settings).await.unwrap(),
            libraries: Arc::new(libraries),
            rehearsal: indexer.clone().into(),
            indexer,
            wallet: None,
            operator: Some(case.operator),
            receipts: Arc::new(SimReceiptStore::new(settings.mcp.sim_receipt_ttl_blocks)),
            forks: Arc::new(ForkManager::new()),
            audit: Arc::new(AuditLog::open(&scratch.path().join("audit.jsonl")).unwrap()),
            tenderly: None,
            mandates,
            staleness: Arc::new(FileStaleness {
                path: settings.mcp.staleness_file.clone(),
            }),
            quotes: Arc::new(orbit_mcp::quotes::QuoteStore::new(30)),
            adapters: vec![],
            feed: orbit_mcp::feed::FeedCache::new(),
            provenance: Arc::new(std::sync::RwLock::new(provenance)),
            severity: Arc::new(StaticSeverity(orbit_mcp::policy::Severity::Normal)),
            settings,
        };
        let provider = ctx.providers.get(&cfg.chain).unwrap();
        assert_eq!(provider.get_chain_id().await.unwrap(), case.chain_id);
        assert_eq!(
            provider.get_block_number().await.unwrap(),
            case.anchor_block
        );
        // Pin the controller's specific local fixture state, not merely its port.
        let block: serde_json::Value = provider
            .raw_request(
                "eth_getBlockByNumber".into(),
                (format!("0x{:x}", case.anchor_block), false),
            )
            .await
            .unwrap();
        assert_eq!(
            block["hash"].as_str().unwrap().to_ascii_lowercase(),
            case.anchor_hash.to_ascii_lowercase()
        );
        let module = IMakinaXModule::new(cfg.module, provider);
        assert_eq!(module.operatingMode().call().await.unwrap(), 2);
        assert_eq!(
            module.accountingCurrency().call().await.unwrap(),
            Address::ZERO,
            "USD reference fixture"
        );
        let token = IERC20::new(case.token, provider);
        assert_eq!(token.decimals().call().await.unwrap(), case.token_decimals);
        let source_before = token.balanceOf(cfg.safe).call().await.unwrap();
        if let Some(price) = &case.expected_usd_price {
            assert_eq!(
                IOracleRegistry::new(cfg.module, provider)
                    .getReferencePrice(case.token)
                    .call()
                    .await
                    .unwrap(),
                price.parse::<U256>().unwrap()
            );
        }
        let sim = pipeline::simulate_with_policy(
            &ctx,
            &case.machine,
            &case.call,
            Some(SimBackend::Fork),
            case.operator,
            ExecTarget::Dev,
            &writes::timings::StallMarker::new(),
        )
        .await
        .unwrap();
        assert!(
            sim.success,
            "{} simulation failed: {:?}",
            case.id, sim.error
        );
        assert_eq!(
            sim.backend, "fork",
            "fallback cannot satisfy measured-flow regression"
        );
        assert_eq!(sim.operating_mode, "WALLED");
        let diff = sim
            .balance_diffs
            .iter()
            .find(|d| d.token.parse::<Address>().ok() == Some(case.token))
            .expect("measured Safe token delta required");
        let before = diff.before.as_ref().unwrap().parse::<U256>().unwrap();
        let after = diff.after.as_ref().unwrap().parse::<U256>().unwrap();
        let outflow = case.expected_outflow.parse::<U256>().unwrap();
        assert_eq!(before.checked_sub(after), Some(outflow));
        assert_eq!(diff.delta, format!("-{outflow}"));
        let facts = pipeline::gather_facts(
            &ctx,
            &case.machine,
            &cfg,
            &case.call,
            &built,
            &sim,
            // A local fork uses practice facts, never the public references.
            true,
        )
        .await
        .unwrap();
        assert_eq!(facts.ccy_decimals, 18, "USD reference is 18dp; USDC is 6dp");
        assert_eq!(
            facts.notional_raw,
            case.expected_usd_notional
                .as_ref()
                .map(|s| s.parse::<U256>().unwrap())
        );
        let decision = sim.policy.as_ref().unwrap();
        assert_eq!(
            decision["governance"]["schema"], "g1",
            "must exercise G1, not corridor fallback"
        );
        assert_eq!(decision["verdict"], case.expected_verdict);
        if let Some(rule) = &case.expected_rule {
            assert_eq!(decision["rule"], *rule, "{} wrong refusal rule", case.id);
        }
        assert_eq!(module.operatingMode().call().await.unwrap(), 2);
        assert_eq!(
            token.balanceOf(cfg.safe).call().await.unwrap(),
            source_before,
            "simulation must not mutate source fixture"
        );
        println!(
            "case={} mode=WALLED token_decimals={} delta={} USD18_notional={:?} verdict={}",
            case.id, case.token_decimals, diff.delta, facts.notional_raw, case.expected_verdict
        );
    }
}
