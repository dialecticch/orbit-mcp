#![cfg(feature = "write")]
//! Blank-slate owner batch with a paid vault package, and the owner-batch count
//! derived from what the run emits.
//!
//! The walk deploys a Safe on a Base fork through the real tools, installs
//! Starter Kit, Basic Ops and USD Yield (paid, vault positions) from the
//! fixture curator (`tests/fixtures/curator`, test key pinned in this scratch
//! config only), and checks the one owner batch:
//! - USD Yield's positions are in the composition;
//! - the module is created first and `enableModule` is the next call, ahead of
//!   every call that configures the module;
//! - `setAllowedInstrRoot` is the last call, and there is exactly one batch;
//! - after applying it as the Safe: the module is enabled, the operator is
//!   registered, the loss caps are non-zero, the waits between actions match
//!   the owner's answer, and the installed root is the composed root;
//! - owner batches + mandate signatures + one funding = 3, counted from the
//!   artifacts the run produced.
//!
//! Run: `ORBIT_E2E_BASE_ANVIL=<orbit-base-anvil> cargo test --test e2e_paid_onboarding -- --ignored --nocapture`
//! (`ORBIT_E2E_RPC_BASE` for an archive RPC; python3 on PATH). Orbit's own Base
//! simulation runs on that binary with `--base`: the composition sets feed
//! routes for native B20 tokens, which stock Anvil cannot execute.

use std::path::Path;

use alloy::primitives::{Address, U256, keccak256};
use alloy::providers::{Provider, ProviderBuilder};
use orbit_mcp::settings::Settings;

fn fork_rpc() -> String {
    std::env::var("ORBIT_E2E_RPC_BASE")
        .unwrap_or_else(|_| "https://base.gateway.tenderly.co".into())
}

async fn call(
    cfg_path: &Path,
    state: &Path,
    tool: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let mut settings = Settings::load_from(cfg_path).map_err(|e| e.to_string())?;
    // Fork harnesses skip the Terms like the access code.
    settings.packages.terms_gate = false;
    settings.state_dir = Some(state.to_path_buf());
    settings.owner.token_file = state.join("owner-token");
    settings.config_path = Some(cfg_path.to_path_buf());
    orbit_mcp::cli::call_tool(settings, tool, args).await
}

async fn rpc(url: &str, method: &str, params: serde_json::Value) -> serde_json::Value {
    reqwest::Client::new()
        .post(url)
        .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
        .send()
        .await
        .expect("rpc")
        .json()
        .await
        .expect("rpc json")
}

/// Send as `from` on the fork and require a mined, successful receipt.
async fn send_as(url: &str, from: Address, to: Address, data: &str) {
    rpc(
        url,
        "anvil_impersonateAccount",
        serde_json::json!([format!("{from:?}")]),
    )
    .await;
    rpc(
        url,
        "anvil_setBalance",
        serde_json::json!([format!("{from:?}"), "0x8AC7230489E80000"]),
    )
    .await;
    let sent = rpc(
        url,
        "eth_sendTransaction",
        serde_json::json!([{ "from": format!("{from:?}"), "to": format!("{to:?}"),
                             "data": data, "gas": "0x300000" }]),
    )
    .await;
    let hash = sent["result"]
        .as_str()
        .unwrap_or_else(|| panic!("send failed: {sent}"))
        .to_string();
    for _ in 0..100 {
        let r = rpc(url, "eth_getTransactionReceipt", serde_json::json!([hash])).await;
        if let Some(status) = r["result"]["status"].as_str() {
            assert_eq!(status, "0x1", "the batch call to {to:?} reverted: {r}");
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("not mined: {hash}");
}

async fn read_word(url: &str, to: Address, data: Vec<u8>) -> U256 {
    let r = rpc(
        url,
        "eth_call",
        serde_json::json!([{ "to": format!("{to:?}"),
            "data": format!("0x{}", alloy::primitives::hex::encode(&data)) }, "latest"]),
    )
    .await;
    let h = r["result"].as_str().unwrap_or("0x0");
    U256::from_str_radix(h.trim_start_matches("0x"), 16).unwrap_or_default()
}

fn selector(sig: &str) -> Vec<u8> {
    keccak256(sig.as_bytes())[..4].to_vec()
}

fn with_address(sig: &str, a: Address) -> Vec<u8> {
    let mut d = selector(sig);
    d.extend_from_slice(&[0u8; 12]);
    d.extend_from_slice(a.as_slice());
    d
}

struct Curator {
    child: std::process::Child,
    url: String,
}

impl Drop for Curator {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn fixture_curator() -> Curator {
    use std::io::BufRead;
    let mut child = std::process::Command::new("python3")
        .arg(format!(
            "{}/tests/fixtures/curator/serve.py",
            env!("CARGO_MANIFEST_DIR")
        ))
        .args(["--port", "0", "--state", "current"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("python3 runs the fixture curator");
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let url = line.split_whitespace().last().unwrap().to_string();
    assert!(url.starts_with("http://127.0.0.1:"), "{line}");
    Curator { child, url }
}

fn test_curator_address() -> String {
    let v: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(format!(
            "{}/tests/fixtures/curator/test-curator.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap(),
    )
    .unwrap();
    v["address"].as_str().unwrap().to_string()
}

#[tokio::test]
#[ignore = "spawns an anvil fork of Base and the fixture curator"]
async fn a_blank_safe_with_paid_vault_packages_gets_one_owner_batch() {
    const STARTER_KIT: &str = "dialectic/starter-kit";
    const BASIC_OPS: &str = "dialectic/basic-ops-subscribe";
    const VAULTS: &str = "dialectic/usd-yield";
    /// The wait the owner chose (2 minutes, one of the offered values).
    const MODULE_WAIT_S: u64 = 120;

    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    unsafe {
        std::env::set_var("ORBIT_STATE_DIR", state);
        // A fork Safe must never reach api.safe.global.
        std::env::set_var("ORBIT_TX_SERVICE_URL", "http://127.0.0.1:9");
    }
    let anvil = alloy::node_bindings::Anvil::new()
        .fork(fork_rpc())
        .try_spawn()
        .expect("anvil spawn");
    let url = anvil.endpoint();
    let curator = fixture_curator();
    // Loopback curator + loopback RPCs only: the one place this hook works.
    unsafe { std::env::set_var("ORBIT_TEST_CURATOR_URL", &curator.url) };

    // Orbit's own Base simulation: the raw pinned binary, named explicitly so
    // it runs with `--base` (native B20 tokens).
    let base_anvil = std::env::var("ORBIT_E2E_BASE_ANVIL")
        .expect("ORBIT_E2E_BASE_ANVIL: Orbit's own Base simulation");
    let cfg_path = state.join("config.toml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
base = "{url}"

[packages]
# The access-code gate is the product default; these fresh-install
# harnesses test setup, not the gate (tests/access_code_gate.rs does).
private_beta = false
catalog_url = "{cat}/v1/catalog"
dir = "{pkgs}"

[packages.trusted_curators]
dialectic = "{pin}"

[safes.my-safe]
chain = "base"
safe = "0x0000000000000000000000000000000000000000"
module = "0x0000000000000000000000000000000000000000"
default_context = true

[fork]
base_anvil_path = {base_anvil}
"#,
            db = state.join("t.db").display(),
            audit = state.join("audit.jsonl").display(),
            cat = curator.url,
            pin = test_curator_address(),
            pkgs = state.join("packages").display(),
            base_anvil = serde_json::to_string(&base_anvil).unwrap(),
        ),
    )
    .unwrap();

    // ── keys, saved and acknowledged the way a careful client does ────────
    let ks = call(
        &cfg_path,
        state,
        "create_operator_keystore",
        serde_json::json!({}),
    )
    .await
    .expect("operator keystore");
    let operator: Address = ks["address"].as_str().unwrap().parse().unwrap();
    let (download_id, _backup) = orbit_mcp::recovery::download(state).expect("recovery download");
    orbit_mcp::recovery::acknowledge(state, &download_id).expect("test-client acknowledgement");
    let reader = ProviderBuilder::new()
        .connect_http(url.parse().unwrap())
        .erased();
    reader
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (operator, U256::from(10u64).pow(U256::from(20u64))),
        )
        .await
        .expect("fund operator");

    // ── quick setup deploys the Safe and module on the fork ───────────────
    call(
        &cfg_path,
        state,
        "record_quick_setup_inputs",
        serde_json::json!({
            "chain": "base",
            "signers": ["0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"],
            "threshold": 1,
            "tier": "free"
        }),
    )
    .await
    .expect("inputs");
    let report = call(
        &cfg_path,
        state,
        "run_quick_setup",
        serde_json::json!({ "owner_started": true, "chain": "base", "rpc": url }),
    )
    .await
    .expect("run_quick_setup");
    let safe: Address = report["safe"]
        .as_str()
        .unwrap_or_else(|| panic!("no Safe deployed: {}", report["stopped"]))
        .parse()
        .unwrap();
    let loaded = Settings::load_from(&cfg_path).unwrap();
    let (machine, cfg) = loaded
        .machines
        .iter()
        .find(|(_, m)| m.safe == safe)
        .map(|(n, m)| (n.clone(), m.clone()))
        .expect("the deployed Safe is configured");
    let module = cfg.module;
    println!("deployed safe={safe:?} module={module:?} machine={machine}");

    // ── the paid packages: the fixture curator's local key, bound to this Safe
    let set_safe = reqwest::Client::new()
        .post(format!("{}/__fixture/state", curator.url))
        .json(&serde_json::json!({"safe": format!("{safe:?}"), "state": "current"}))
        .send()
        .await
        .unwrap();
    assert!(set_safe.status().is_success());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    orbit_mcp::credentials::CredentialStore::new(loaded.credentials_dir())
        .store(
            "dialectic",
            "local-entitlement-test-only",
            &curator.url,
            now,
            Some(safe),
        )
        .unwrap();
    for package in [STARTER_KIT, BASIC_OPS, VAULTS] {
        call(
            &cfg_path,
            state,
            "install_package",
            serde_json::json!({"safe": machine, "package_id": package, "accept_issues": true}),
        )
        .await
        .unwrap_or_else(|e| panic!("install {package}: {e}"));
    }

    // ── one global mandate: ONE activation message to sign ────────────────
    let proposed = call(
        &cfg_path,
        state,
        "propose_global_mandate",
        serde_json::json!({"profile": {
            "intent": "yield", "allow_debt": false, "assets": ["USDC"],
            "intended_deposit": "1000", "risk": "balanced",
        }}),
    )
    .await
    .expect("mandate proposal");
    let mandate_signatures = usize::from(proposed["message_to_sign"].as_str().is_some());

    call(
        &cfg_path,
        state,
        "select_setup_packages",
        serde_json::json!({
            "chain": "base",
            "package_ids": [STARTER_KIT, BASIC_OPS, VAULTS],
            "safe": machine,
            "expected_safe": safe.to_checksum(None),
            "expected_chain_id": 8453u64,
        }),
    )
    .await
    .expect("confirm the package selection");

    let composition = call(
        &cfg_path,
        state,
        "compose_root",
        // The owner's wait between actions (one of the offered 30/120/600/1800).
        serde_json::json!({"safe": machine, "include_requirements": true,
                           "accept_suspect_routes": true,
                           "module_cooldown_seconds": MODULE_WAIT_S}),
    )
    .await
    .expect("compose Starter Kit + Basic Ops + USD Yield on the Base fork");
    // The paid vault package is in the composition, not just installed.
    let usd_yield: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(format!(
            "{}/tests/fixtures/curator/packages/dialectic/usd-yield/0.12.1/manifest.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap(),
    )
    .unwrap();
    let composed = composition.to_string();
    let vault_positions: Vec<&str> = usd_yield["chains"]["8453"]["positions"]
        .as_array()
        .expect("USD Yield has Base positions")
        .iter()
        .filter_map(|p| p["positionId"].as_str())
        .collect();
    assert!(
        vault_positions.iter().any(|id| composed.contains(id)),
        "no USD Yield position reached the composition: {vault_positions:?}"
    );
    let mut owner_batches = usize::from(!composition["tx_builder_json"].is_null());
    let composed_root = composition["root_diff"]["new_root"]
        .as_str()
        .expect("composed root")
        .to_lowercase();

    let generated = call(
        &cfg_path,
        state,
        "generate_onboarding_batch",
        serde_json::json!({"safe": machine, "accept_suspect_routes": true}),
    )
    .await
    .expect("the owner batch generates");
    let txs = generated
        .pointer("/tx_builder_json/transactions")
        .and_then(|t| t.as_array())
        .cloned()
        .expect("one Safe Transaction Builder batch");
    owner_batches += 1;
    let calls: Vec<String> = generated["calls"]
        .as_array()
        .expect("call summary")
        .iter()
        .map(|c| c.as_str().unwrap_or_default().to_string())
        .collect();
    println!("owner batch: {} call(s)", calls.len());
    for c in &calls {
        println!("  {c}");
    }

    // The Safe is owned by the wallets from creation and the batch itself
    // creates the module (createModuleFree, stage 0), so enableModule is the
    // second call, before any call that configures the module. The root is last.
    assert!(
        calls
            .first()
            .is_some_and(|c| c.contains("createModuleFree")),
        "the module creation must be the FIRST call: {calls:#?}"
    );
    assert!(
        calls.get(1).is_some_and(|c| c.contains("enableModule")),
        "enableModule must be the SECOND call, right after the module is created: {calls:#?}"
    );
    assert_eq!(
        calls.iter().filter(|c| c.contains("enableModule")).count(),
        1
    );
    assert!(
        calls
            .last()
            .is_some_and(|c| c.contains("setAllowedInstrRoot")),
        "the composed root must be the LAST call: {calls:#?}"
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.contains("setAllowedInstrRoot"))
            .count(),
        1,
        "exactly one root call"
    );
    let root_at = calls.len() - 1;
    for cap in [
        "setMaxPositionIncreaseLossBps",
        "setMaxPositionDecreaseLossBps",
        "setMaxSwapLossBps",
    ] {
        let i = calls
            .iter()
            .position(|c| c.contains(cap))
            .unwrap_or_else(|| panic!("{cap} is not in the batch: {calls:#?}"));
        assert!(i < root_at, "{cap} must precede the root");
    }
    // The owner's chosen wait rides in the same batch, before the root.
    for setter in ["setSwapCooldownDuration", "setInstrCooldownDuration"] {
        let i = calls
            .iter()
            .position(|c| c.contains(setter))
            .unwrap_or_else(|| panic!("{setter} is not in the batch: {calls:#?}"));
        assert!(i < root_at, "{setter} must precede the root");
    }

    // ── apply it as the Safe, then read the chain ─────────────────────────
    for t in &txs {
        let to: Address = t["to"].as_str().unwrap().parse().unwrap();
        send_as(&url, safe, to, t["data"].as_str().unwrap()).await;
    }
    assert_eq!(
        read_word(&url, safe, with_address("isModuleEnabled(address)", module)).await,
        U256::from(1),
        "post-batch: the module is enabled"
    );
    assert_eq!(
        read_word(&url, module, with_address("isOperator(address)", operator)).await,
        U256::from(1),
        "post-batch: the operator is registered"
    );
    for cap in [
        "maxPositionIncreaseLossBps()",
        "maxPositionDecreaseLossBps()",
        "maxSwapLossBps()",
    ] {
        assert!(
            read_word(&url, module, selector(cap)).await > U256::ZERO,
            "post-batch: {cap} is set (a fresh module ships 0)"
        );
    }
    for wait in ["swapCooldownDuration()", "instrCooldownDuration()"] {
        assert_eq!(
            read_word(&url, module, selector(wait)).await,
            U256::from(MODULE_WAIT_S),
            "post-batch: {wait} is the owner's chosen wait (a fresh module ships 0)"
        );
    }
    let installed = read_word(&url, module, selector("allowedInstrRoot()")).await;
    assert_eq!(
        format!("{installed:#066x}"),
        composed_root,
        "post-batch: the installed root is the composed root"
    );

    // ── owner-batch count, derived from what the run emitted ──────────────
    // Funding is a deposit Orbit observes, not an artifact it emits: the one
    // honest constant beside two counted terms.
    const FUNDING_ACTIONS: usize = 1;
    let human_actions = owner_batches + mandate_signatures + FUNDING_ACTIONS;
    assert_eq!(
        human_actions, 3,
        "§5.1: owner batches={owner_batches}, mandate signatures={mandate_signatures}, \
         funding={FUNDING_ACTIONS}"
    );
    println!(
        "MEASURED: {human_actions} human actions = {owner_batches} batch + \
         {mandate_signatures} signature + {FUNDING_ACTIONS} funding"
    );
    drop(curator);
    drop(anvil);
}
