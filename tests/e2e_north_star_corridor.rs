//! Pre-release walk of the North Star Option 1 corridor on a Base anvil fork.
//!
//! Infra:
//! - Isolated `ORBIT_STATE_DIR`, never `~/.orbit`.
//! - Anvil fork of Base. A fork-only Safe is never indexed by the production
//!   tx-service (`GET /v1/safes/{addr}/` returns 404), a harness limit rather
//!   than a product halt. **Never POST a fork Safe to the production tx-service.**
//! - The Safe is created owned by the owner's wallet; the owner signs the
//!   presented setup digest and the agent executes it with that signature,
//!   paying the gas (no tx-service, no impersonation).
//!
//! Scores free deployment, signed corridor installs, local composition,
//! one generated owner batch, on-chain root adoption, and first-swap quoting.
//!
//! Run (before any release):
//!   ./scripts/prerelease-corridor.sh
//!
//! The script sets an isolated HOME, snapshots ORBIT_HOST_HOME, and points
//! ORBIT_TX_SERVICE_URL at a dead local port so a fork Safe cannot be POSTed to
//! api.safe.global. Running this test directly should do the same.
//!
//! Or directly:
//!   ORBIT_E2E_RPC_BASE=<archive url> \
//!     cargo test --test e2e_north_star_corridor --features write -- --ignored --nocapture

#![cfg(feature = "write")]

use std::path::Path;

use alloy::primitives::{Address, U256};
use alloy::providers::{Provider, ProviderBuilder};
use orbit_mcp::onboard::corridor;
use orbit_mcp::settings::Settings;

/// The wait between actions the owner chose (one of the offered values).
const MODULE_WAIT_S: u64 = 120;

fn fork_rpc() -> String {
    std::env::var("ORBIT_E2E_RPC_BASE")
        .or_else(|_| std::env::var("ORBIT_FORK_RPC"))
        .unwrap_or_else(|_| "https://base.gateway.tenderly.co".into())
}

/// The operator's real `~/.orbit`. Prefer `ORBIT_HOST_HOME` (the home
/// `prerelease-corridor.sh` snapshotted before overriding `HOME`) so a walk
/// whose `$HOME` is `/tmp/…` still proves it did not write the host Orbit.
fn host_makinax_dir() -> std::path::PathBuf {
    let home = std::env::var("ORBIT_HOST_HOME")
        .or_else(|_| std::env::var("HOME"))
        .expect("HOME or ORBIT_HOST_HOME");
    std::path::PathBuf::from(home).join(".orbit")
}

fn fingerprint(root: &Path) -> Vec<String> {
    if !root.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else {
                let len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                out.push(format!("{} {len}", p.display()));
            }
        }
    }
    walk(root, &mut out);
    out.sort();
    out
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

struct Check {
    id: &'static str,
    ok: bool,
    detail: String,
}

impl Check {
    fn new(id: &'static str, ok: bool, detail: impl Into<String>) -> Self {
        Self {
            id,
            ok,
            detail: detail.into(),
        }
    }
}

fn print_scorecard(checks: &[Check]) {
    let pass = checks.iter().filter(|c| c.ok).count();
    println!(
        "\n── North Star corridor scorecard: {pass}/{} ──",
        checks.len()
    );
    for c in checks {
        println!(
            "  {} {} — {}",
            if c.ok { "OK" } else { "GAP" },
            c.id,
            c.detail
        );
    }
}

/// Fresh Option 1 Orbit on a Base fork: deploy, write config, install
/// starter-kit, generate the owner batch, apply it as the Safe.
#[tokio::test]
#[ignore = "spawns an anvil fork of Base — pre-release corridor walk"]
async fn free_tier_corridor_on_a_base_fork() {
    let before = fingerprint(&host_makinax_dir());
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let prev_tx = std::env::var("ORBIT_TX_SERVICE_URL").ok();
    unsafe {
        std::env::set_var("ORBIT_STATE_DIR", state);
        // Dead local port — a fork Safe must never reach api.safe.global.
        if prev_tx.is_none() {
            std::env::set_var("ORBIT_TX_SERVICE_URL", "http://127.0.0.1:9");
        }
    }

    let anvil = alloy::node_bindings::Anvil::new()
        .fork(fork_rpc())
        .try_spawn()
        .expect("anvil spawn");
    let url = anvil.endpoint();
    println!("anvil fork at {url}");

    let manifest: serde_json::Value = serde_json::from_str(include_str!(
        "fixtures/dialectic-starter-kit-0.9.0.manifest.json"
    ))
    .expect("starter-kit fixture");
    let basic: serde_json::Value = serde_json::from_str(include_str!(
        "fixtures/dialectic-basic-ops-subscribe-0.2.0.manifest.json"
    ))
    .expect("basic-ops fixture");
    let catalog = serde_json::json!({ "schema_version": "1", "packages": [manifest, basic] });
    let cat = state.join("catalog.json");
    std::fs::write(&cat, catalog.to_string()).unwrap();

    let integrations = orbit_mcp::compose::transpile::ensure_integrations_for(
        state,
        "MakinaHQ/makina-test-integrations",
        "b943c5fe65ac370998a104f5d8b18fd98c46b0d4",
    )
    .expect("stage the signed fixture source at its pinned ref");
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
catalog_url = "{cat}"
dir = "{pkgs}"

[compose]
integrations_dir = "{integrations}"
integrations_repo = "https://github.com/MakinaHQ/makina-test-integrations"
integrations_ref = "b943c5fe65ac370998a104f5d8b18fd98c46b0d4"

[safes.my-safe]
chain = "base"
safe = "0x0000000000000000000000000000000000000000"
module = "0x0000000000000000000000000000000000000000"
default_context = true
"#,
            db = state.join("t.db").display(),
            audit = state.join("audit.jsonl").display(),
            cat = cat.display(),
            pkgs = state.join("packages").display(),
            integrations = integrations.display(),
        ),
    )
    .unwrap();
    // Orbit's own batch simulation on Base needs the Base-capable anvil; without
    // it the batch can't be verified, and a batch that creates the module is
    // refused rather than delivered unverified. `ORBIT_E2E_BASE_ANVIL` names it.
    if let Ok(path) = std::env::var("ORBIT_E2E_BASE_ANVIL") {
        let mut config = std::fs::read_to_string(&cfg_path).unwrap();
        config.push_str(&format!(
            "\n[fork]\nbase_anvil_path = {}\n",
            serde_json::to_string(&path).unwrap()
        ));
        std::fs::write(&cfg_path, config).unwrap();
    }

    let ks = call(
        &cfg_path,
        state,
        "create_operator_keystore",
        serde_json::json!({}),
    )
    .await
    .expect("operator keystore");
    let operator: Address = ks["address"].as_str().expect("addr").parse().unwrap();
    let guardian_addr = ks["guardian"]["address"].as_str().map(str::to_string);

    // This disposable test client actually saves and verifies both recovery
    // pairs before attesting completion. It is not a real-user acknowledgement.
    assert_eq!(orbit_mcp::recovery::status(state)["saved_by_user"], false);
    let (download_id, backup) =
        orbit_mcp::recovery::download(state).expect("test recovery download");
    let restore = tempfile::tempdir().expect("private test recovery directory");
    let backup_path = restore.path().join("recovery.json");
    orbit_mcp::perms::write_private(&backup_path, &backup).expect("save private test backup");
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&backup_path).unwrap()).unwrap();
    let keys = saved["keys"].as_array().unwrap();
    assert_eq!(keys.len(), 2);
    for key in keys {
        let path = restore
            .path()
            .join(format!("{}.json", key["role"].as_str().unwrap()));
        orbit_mcp::perms::write_private(&path, &serde_json::to_vec(&key["keystore"]).unwrap())
            .unwrap();
        let signer = alloy::signers::local::PrivateKeySigner::decrypt_keystore(
            &path,
            key["passphrase"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(signer.address()).unwrap(),
            key["address"]
        );
    }
    assert_eq!(orbit_mcp::recovery::status(state)["saved_by_user"], false);
    orbit_mcp::recovery::acknowledge(state, &download_id)
        .expect("explicit verified test-client acknowledgement");
    assert_eq!(orbit_mcp::recovery::status(state)["saved_by_user"], true);
    drop(restore);

    let reader = ProviderBuilder::new()
        .connect_http(url.parse().expect("url"))
        .erased();
    reader
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (operator, U256::from(10u64).pow(U256::from(20u64))),
        )
        .await
        .expect("fund operator");

    call(
        &cfg_path,
        state,
        "record_quick_setup_inputs",
        serde_json::json!({
            "chain": "base",
            "signers": ["0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"],
            "threshold": 1,
            "tier": "free",
            // The owner's answer to the batch's one wait question (2 minutes,
            // one of the offered 30/120/600/1800 seconds).
            "module_cooldown_seconds": MODULE_WAIT_S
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
    println!(
        "run_quick_setup reached={} complete={} next={} stopped={}",
        report["reached"], report["complete"], report["next"], report["stopped"]
    );
    assert!(
        report["safe"].as_str().is_some(),
        "deployment did not produce a Safe: {}",
        report["stopped"]
    );

    let st = call(
        &cfg_path,
        state,
        "get_onboarding_status",
        serde_json::json!({ "chain": "base" }),
    )
    .await
    .expect("status");

    let loaded = Settings::load_from(&cfg_path).expect("reload");
    let machine = report["corridor"]["machine"]
        .as_str()
        .or_else(|| {
            loaded
                .machines
                .keys()
                .find(|n| *n != "my-safe")
                .map(String::as_str)
        })
        .unwrap_or("base-safe");
    let next = report["next"].as_str().unwrap_or("");
    let current = st["current"].as_str().unwrap_or("");

    let mut checks = vec![
        Check::new(
            "guardian_with_operator",
            guardian_addr.as_ref().is_some_and(|a| a.starts_with("0x")),
            guardian_addr.unwrap_or_else(|| "no guardian block".into()),
        ),
        Check::new(
            "safe_deployed",
            report["safe"].as_str().is_some(),
            format!("{}", report["safe"]),
        ),
        Check::new(
            "module_deployed",
            report["module"].as_str().is_some(),
            format!("{}", report["module"]),
        ),
        Check::new(
            "config_written",
            report["corridor"]["recorded"] == true
                && loaded
                    .machines
                    .values()
                    .any(|m| m.safe != Address::ZERO && m.chain == "base"),
            format!(
                "corridor={} machines={:?}",
                report["corridor"]["outcome"],
                loaded.machines.keys().collect::<Vec<_>>()
            ),
        ),
        Check::new(
            "no_configure_safe_leftover",
            !next.contains("configure_safe"),
            next.to_string(),
        ),
        Check::new(
            "starter_swapper",
            loaded
                .machines
                .get(machine)
                .and_then(|m| m.swappers.get(corridor::STARTER_KIT_SWAPPER_ADAPTER))
                .copied()
                == Some(corridor::STARTER_KIT_SWAPPER_ID),
            format!(
                "kyber={:?}",
                loaded
                    .machines
                    .get(machine)
                    .and_then(|m| m.swappers.get("kyber"))
            ),
        ),
        Check::new(
            "deploy_waits_for_corridor",
            report["corridor"]["composed"]["skipped"] == true
                || report["corridor"]["composed"].is_null(),
            format!("{}", report["corridor"]["composed"]),
        ),
        Check::new(
            "cursor_follows_rail",
            current != "identity_ok" && !current.is_empty(),
            format!("current={current} stage_id={}", st["current_stage_id"]),
        ),
    ];

    let mut installed = Vec::new();
    for package in [corridor::STARTER_KIT, corridor::BASIC_OPS] {
        let receipt = call(
            &cfg_path,
            state,
            "install_package",
            serde_json::json!({"safe":machine,"package_id":package}),
        )
        .await
        .expect("install signed corridor fixture");
        installed.push(receipt);
    }
    checks.push(Check::new(
        "corridor_packages_installed",
        installed.len() == 2,
        "both signed fixtures installed through MCP",
    ));
    assert_eq!(
        loaded
            .machines
            .values()
            .filter(|m| m.chain == "base")
            .count(),
        1,
        "normal deployment must replace the zero-address bootstrap placeholder"
    );
    // `setup_scope` is required on a configured setup: the selection must name
    // the exact destination Safe (address and chain).
    let destination = loaded
        .machines
        .get(machine)
        .expect("the deployed Safe is configured")
        .safe;
    call(
        &cfg_path,
        state,
        "select_setup_packages",
        serde_json::json!({
            "chain": "base",
            "package_ids": [corridor::STARTER_KIT, corridor::BASIC_OPS],
            "safe": machine,
            "expected_safe": destination.to_checksum(None),
            "expected_chain_id": 8453u64,
        }),
    )
    .await
    .expect("confirm the complete explicit test package selection before composition");

    let composition = call(
        &cfg_path,
        state,
        "compose_root",
        serde_json::json!({"safe":machine}),
    )
    .await
    .expect("compose current free corridor with fork proof");
    assert!(
        composition["tx_builder_json"].is_null(),
        "initial composition must leave one signable artifact to onboarding"
    );
    let root = composition["root_diff"]["new_root"]
        .as_str()
        .expect("composed root");
    let rootfile = composition["reproducibility"]["rootfile_file"]
        .as_str()
        .expect("rootfile");
    let generated = call(
        &cfg_path,
        state,
        "generate_onboarding_batch",
        serde_json::json!({"safe":machine}),
    )
    .await
    .expect("generate the one owner batch");
    let calls = generated
        .get("calls")
        .or_else(|| generated.pointer("/tx_builder_json/transactions"))
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let call_text = calls.to_string();
    checks.push(Check::new(
        "batch_includes_feeds",
        call_text.contains("setFeedRoute") || call_text.contains("setFeed"),
        format!(
            "generated.ok={} excerpt={}",
            generated["nothing_to_do"],
            &call_text[..call_text.len().min(240)]
        ),
    ));
    checks.push(Check::new(
        "batch_includes_add_guardian",
        call_text.contains("addGuardian"),
        format!("guardian in batch: {}", call_text.contains("addGuardian")),
    ));
    checks.push(Check::new(
        "batch_includes_add_operator",
        call_text.contains("addOperator"),
        format!("operator in batch: {}", call_text.contains("addOperator")),
    ));
    checks.push(Check::new(
        "batch_includes_wait",
        call_text.contains("setSwapCooldownDuration")
            && call_text.contains("setInstrCooldownDuration"),
        "the owner's chosen wait between actions rides in the one owner batch (#192)",
    ));
    checks.push(Check::new(
        "batch_includes_root",
        call_text.contains("setAllowedInstrRoot"),
        "initial root belongs to the one owner batch",
    ));

    // The owner signs the presented setup digest in their wallet (here anvil's
    // first key, the walk's recorded owner), and the agent broadcasts
    // execTransaction with that signature and pays the gas; the owner needs no
    // gas. The receipt's gas is the budget's measurement.
    let presented = call(
        &cfg_path,
        state,
        "present_batch_for_signing",
        serde_json::json!({"safe": machine}),
    )
    .await
    .expect("present the setup batch for signing");
    let digest = presented["digest"].as_str().expect("a digest to sign");
    let owner_key: alloy::signers::local::PrivateKeySigner =
        "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"
            .parse()
            .expect("anvil key 0");
    let digest_bytes = alloy::hex::decode(digest.trim_start_matches("0x")).expect("hex digest");
    let signature = alloy::signers::Signer::sign_message(&owner_key, &digest_bytes)
        .await
        .expect("sign the digest");
    let executed = call(
        &cfg_path,
        state,
        "submit_batch_signature",
        serde_json::json!({
            "presentation_id": presented["presentation_id"],
            "signature": format!("0x{}", alloy::hex::encode(signature.as_bytes())),
        }),
    )
    .await
    .expect("the agent executes the signed setup batch");
    println!(
        "setup batch executed by the agent: gas_used={} calls={}",
        executed["gas_used"],
        presented["calls"].as_array().map(|c| c.len()).unwrap_or(0)
    );
    checks.push(Check::new(
        "batch_executed_by_agent_with_owner_signature",
        executed["stage"] == "executed" && executed["status_ok"] == true,
        format!(
            "stage={} ok={} gas_used={}",
            executed["stage"], executed["status_ok"], executed["gas_used"]
        ),
    ));

    let config = std::fs::read_to_string(&cfg_path).unwrap();
    let header = format!("[safes.{machine}]");
    let replacement = format!(
        "{header}\nrootfile = {}",
        serde_json::to_string(&format!("local:{rootfile}")).unwrap()
    );
    assert!(config.contains(&header));
    std::fs::write(&cfg_path, config.replacen(&header, &replacement, 1)).unwrap();
    let live_root = orbit_mcp::instructions::verify::fetch_onchain_root(
        &reader,
        loaded.machines[machine].module,
    )
    .await
    .expect("read adopted root");
    let module =
        orbit_mcp::chain::module::IMakinaXModule::new(loaded.machines[machine].module, &reader);
    let waits = (
        module.swapCooldownDuration().call().await.ok(),
        module.instrCooldownDuration().call().await.ok(),
    );
    checks.push(Check::new(
        "wait_applied",
        waits
            == (
                Some(U256::from(MODULE_WAIT_S)),
                Some(U256::from(MODULE_WAIT_S)),
            ),
        format!("swap/instruction waits on chain: {waits:?}"),
    ));
    checks.push(Check::new(
        "root_adopted",
        format!("{live_root:?}").eq_ignore_ascii_case(root),
        format!("live root {live_root:?}"),
    ));

    // Working Kit: a live first-swap quote on starter-kit assets (Base
    // WETH → USDC). Quoting is off-chain (Kyber); it does not need a root.
    const WETH: &str = "0x4200000000000000000000000000000000000006";
    const USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
    match call(
        &cfg_path,
        state,
        "get_swap_quote",
        serde_json::json!({
            "safe": machine,
            "input_token": WETH,
            "output_token": USDC,
            "input_amount": "10000000000000000"
        }),
    )
    .await
    {
        Ok(q) => checks.push(Check::new(
            "first_swap_quote",
            q.get("quote_id")
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.is_empty())
                && q.get("expected_out").is_some(),
            format!("adapter={} out={}", q["adapter"], q["expected_out"]),
        )),
        Err(e) => checks.push(Check::new("first_swap_quote", false, e)),
    }

    let st2 = call(
        &cfg_path,
        state,
        "get_onboarding_status",
        serde_json::json!({ "chain": "base" }),
    )
    .await
    .unwrap_or(serde_json::json!({}));
    let fs = &st2["first_swap"]["base"];
    let fs_state = fs["state"].as_str().unwrap_or("");
    checks.push(Check::new(
        "first_swap_on_status",
        fs_state == "available",
        format!("{fs}"),
    ));

    let verification = call(
        &cfg_path,
        state,
        "verify_setup",
        serde_json::json!({"safe":machine}),
    )
    .await
    .expect("verify adopted corridor");
    println!("verify_setup after root adoption: {}", verification);
    checks.push(Check::new(
        "rootfile_loaded",
        !verification["unrooted"].is_object(),
        "verification uses the adopted rootfile",
    ));

    print_scorecard(&checks);

    let after = fingerprint(&host_makinax_dir());
    unsafe {
        match prev_tx {
            Some(v) => std::env::set_var("ORBIT_TX_SERVICE_URL", v),
            None => std::env::remove_var("ORBIT_TX_SERVICE_URL"),
        }
        std::env::remove_var("ORBIT_STATE_DIR");
    }
    assert_eq!(
        before, after,
        "pre-release walk wrote into the host ~/.orbit — isolation failed"
    );

    let critical: Vec<_> = checks
        .iter()
        .filter(|c| {
            matches!(
                c.id,
                "guardian_with_operator"
                    | "safe_deployed"
                    | "module_deployed"
                    | "config_written"
                    | "no_configure_safe_leftover"
                    | "cursor_follows_rail"
                    | "deploy_waits_for_corridor"
                    | "root_adopted"
                    | "batch_includes_add_guardian"
                    | "batch_includes_add_operator"
                    | "batch_includes_root"
                    | "batch_includes_wait"
                    | "wait_applied"
                    | "batch_applied_on_anvil"
                    | "corridor_packages_installed"
                    | "rootfile_loaded"
                    | "first_swap_quote"
            ) && !c.ok
        })
        .collect();
    assert!(
        critical.is_empty(),
        "North Star critical gaps: {:?}",
        critical.iter().map(|c| c.id).collect::<Vec<_>>()
    );
}
