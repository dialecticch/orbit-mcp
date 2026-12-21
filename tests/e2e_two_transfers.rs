//! Base anvil fork: a fresh onboarding where the owner makes exactly two transfers (the one gas
//! figure to the agent's wallet, dollars to the Safe's address) plus one signature, and is never
//! asked for gas again. The spending plan is approved on the owner page and carried out by Orbit.
//! A second walk covers a Safe whose setup finished with no permissions getting its first
//! permissions through Pending changes, with the checkout's fork simulation.
//!
//! Same isolation as `e2e_north_star_corridor` (isolated ORBIT_STATE_DIR,
//! a dead tx-service URL). Needs `ORBIT_E2E_BASE_ANVIL` for Orbit's own
//! Base simulation. With `ORBIT_E2E_SHOTS=<dir>` the walk serves the owner
//! page at step 3, writes `<dir>/ready.json` (port only; the token stays in
//! the state dir) and waits for `<dir>/done` while a browser takes the real
//! step-3 screens and approves the spending plan on the page.
//!
//!   ORBIT_E2E_RPC_BASE=<archive url> ORBIT_E2E_BASE_ANVIL=<path> \
//!     cargo test --test e2e_two_transfers --features write -- --ignored --nocapture

#![cfg(feature = "write")]

#[path = "support/owner_sign.rs"]
mod owner_sign;

use std::path::{Path, PathBuf};

use alloy::primitives::{Address, U256};
use alloy::providers::{DynProvider, Provider, ProviderBuilder};
use orbit_mcp::onboard::corridor;
use orbit_mcp::settings::Settings;

const MODULE_WAIT_S: u64 = 120;
const OWNER: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";
const OWNER_KEY: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
const USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
/// FiatTokenV2_2 keeps balances (with the blacklist bit) at slot 9.
const USDC_BALANCE_SLOT: u64 = 9;
const DOLLARS: u64 = 100_000_000; // 100 USDC

alloy::sol! {
    #[sol(rpc)]
    interface IErc20 {
        function balanceOf(address) external view returns (uint256);
        function transfer(address to, uint256 amount) external returns (bool);
    }
}

fn fork_rpc() -> String {
    std::env::var("ORBIT_E2E_RPC_BASE")
        .unwrap_or_else(|_| "https://base.gateway.tenderly.co".into())
}

async fn call(
    cfg: &Path,
    state: &Path,
    tool: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let mut settings = Settings::load_from(cfg).map_err(|e| e.to_string())?;
    // Fork harnesses skip the Terms like the access code.
    settings.packages.terms_gate = false;
    settings.state_dir = Some(state.to_path_buf());
    settings.owner.token_file = state.join("owner-token");
    settings.config_path = Some(cfg.to_path_buf());
    orbit_mcp::cli::call_tool(settings, tool, args).await
}

struct Check {
    id: &'static str,
    ok: bool,
    detail: String,
}
fn check(checks: &mut Vec<Check>, id: &'static str, ok: bool, detail: impl Into<String>) {
    let detail = detail.into();
    println!("  {} {id} — {detail}", if ok { "OK " } else { "GAP" });
    checks.push(Check { id, ok, detail });
}

/// Every place a response could ask a person to send gas to the agent.
fn asks_for_gas(v: &serde_json::Value) -> Option<String> {
    let text = v.to_string();
    for needle in [
        "to your agent's wallet: 0x",
        "Show tell_the_user exactly as written: it asks for",
        "add gas to your agent",
        "Send gas to",
        "needs ETH for gas",
    ] {
        if let Some(at) = text.find(needle) {
            let from = at.saturating_sub(120);
            return Some(text[from..(at + 80).min(text.len())].to_string());
        }
    }
    None
}

fn wei_from_decimal(s: &str) -> U256 {
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    let mut frac = frac.to_string();
    assert!(frac.len() <= 18, "{s}");
    while frac.len() < 18 {
        frac.push('0');
    }
    U256::from_str_radix(whole, 10).unwrap() * U256::from(10u64).pow(U256::from(18u64))
        + U256::from_str_radix(&frac, 10).unwrap()
}

struct Walk {
    _dir: tempfile::TempDir,
    state: PathBuf,
    cfg: PathBuf,
    _anvil: alloy::node_bindings::AnvilInstance,
    url: String,
    reader: DynProvider,
    operator: Address,
    guardian: Address,
}

async fn start(packages: &[serde_json::Value]) -> Walk {
    // Checkout files refuse a symlinked state path (macOS's /var).
    let dir = tempfile::Builder::new()
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    let state = dir.path().to_path_buf();
    unsafe {
        std::env::set_var("ORBIT_STATE_DIR", &state);
        if std::env::var("ORBIT_TX_SERVICE_URL").is_err() {
            std::env::set_var("ORBIT_TX_SERVICE_URL", "http://127.0.0.1:9");
        }
    }
    let anvil = alloy::node_bindings::Anvil::new()
        .fork(fork_rpc())
        .try_spawn()
        .expect("anvil");
    let url = anvil.endpoint();
    let catalog = serde_json::json!({ "schema_version": "1", "packages": packages });
    let cat = state.join("catalog.json");
    std::fs::write(&cat, catalog.to_string()).unwrap();
    let integrations = orbit_mcp::compose::transpile::ensure_integrations_for(
        &state,
        "MakinaHQ/makina-test-integrations",
        "b943c5fe65ac370998a104f5d8b18fd98c46b0d4",
    )
    .expect("integrations");
    let cfg = state.join("config.toml");
    let mut config = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[owner]
port = 0
token_file = "{token}"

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
        token = state.join("owner-token").display(),
        cat = cat.display(),
        pkgs = state.join("packages").display(),
        integrations = integrations.display(),
    );
    let anvil_path = std::env::var("ORBIT_E2E_BASE_ANVIL")
        .expect("ORBIT_E2E_BASE_ANVIL: Orbit's own Base simulation");
    config.push_str(&format!(
        "\n[fork]\nbase_anvil_path = {}\n",
        serde_json::to_string(&anvil_path).unwrap()
    ));
    std::fs::write(&cfg, config).unwrap();
    // The owner page's token, as `orbit-mcp owner-serve` creates it.
    orbit_mcp::owner::load_or_create_token(&state.join("owner-token")).expect("owner token");

    let ks = call(
        &cfg,
        &state,
        "create_operator_keystore",
        serde_json::json!({}),
    )
    .await
    .expect("keystore");
    let operator: Address = ks["address"].as_str().unwrap().parse().unwrap();
    let guardian: Address = ks["guardian"]["address"].as_str().unwrap().parse().unwrap();
    // The disposable test client saves the recovery pair before attesting it.
    let (download_id, _backup) = orbit_mcp::recovery::download(&state).expect("download");
    orbit_mcp::recovery::acknowledge(&state, &download_id).expect("acknowledge");
    let reader = ProviderBuilder::new()
        .connect_http(url.parse().unwrap())
        .erased();
    Walk {
        _dir: dir,
        state,
        cfg,
        _anvil: anvil,
        url,
        reader,
        operator,
        guardian,
    }
}

impl Walk {
    async fn call(&self, tool: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
        call(&self.cfg, &self.state, tool, args).await
    }
    async fn status(&self) -> serde_json::Value {
        self.call(
            "get_onboarding_status",
            serde_json::json!({"chain": "base"}),
        )
        .await
        .expect("status")
    }
    /// One owner transaction, from the owner's own (anvil-unlocked) wallet.
    async fn owner_send(
        &self,
        tx: alloy::rpc::types::TransactionRequest,
    ) -> alloy::primitives::B256 {
        let hash: alloy::primitives::B256 = self
            .reader
            .raw_request("eth_sendTransaction".into(), (tx,))
            .await
            .expect("owner transfer");
        let mut receipt = serde_json::Value::Null;
        for _ in 0..60 {
            receipt = self
                .reader
                .raw_request("eth_getTransactionReceipt".into(), (hash,))
                .await
                .expect("receipt");
            if !receipt.is_null() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        assert_eq!(receipt["status"], "0x1", "owner transfer reverted");
        hash
    }
    async fn owner_nonce(&self) -> u64 {
        self.reader
            .get_transaction_count(OWNER.parse().unwrap())
            .await
            .unwrap()
    }
    async fn record_inputs(&self) {
        self.call(
            "record_quick_setup_inputs",
            serde_json::json!({"chain": "base", "signers": [OWNER], "threshold": 1, "tier": "free",
                "module_cooldown_seconds": MODULE_WAIT_S}),
        )
        .await
        .expect("inputs");
    }
    fn machine(&self) -> (String, Address) {
        let loaded = Settings::load_from(&self.cfg).unwrap();
        let (name, cfg) = loaded
            .machines
            .iter()
            .find(|(n, m)| *n != "my-safe" && m.chain == "base" && !m.safe.is_zero())
            .expect("the deployed Safe is configured");
        (name.clone(), cfg.safe)
    }
    /// The owner signs the presented setup digest; the agent executes it.
    async fn sign_and_execute(&self, machine: &str) -> serde_json::Value {
        let presented = self
            .call(
                "present_batch_for_signing",
                serde_json::json!({"safe": machine}),
            )
            .await
            .expect("present");
        let key: alloy::signers::local::PrivateKeySigner = OWNER_KEY.parse().unwrap();
        let digest = alloy::hex::decode(
            presented["digest"]
                .as_str()
                .unwrap()
                .trim_start_matches("0x"),
        )
        .unwrap();
        let sig = alloy::signers::Signer::sign_message(&key, &digest)
            .await
            .unwrap();
        self.call(
            "submit_batch_signature",
            serde_json::json!({"presentation_id": presented["presentation_id"],
                "signature": format!("0x{}", alloy::hex::encode(sig.as_bytes()))}),
        )
        .await
        .expect("execute")
    }
}

fn manifests() -> Vec<serde_json::Value> {
    vec![
        serde_json::from_str(include_str!(
            "fixtures/dialectic-starter-kit-0.9.0.manifest.json"
        ))
        .unwrap(),
        serde_json::from_str(include_str!(
            "fixtures/dialectic-basic-ops-subscribe-0.2.0.manifest.json"
        ))
        .unwrap(),
    ]
}

/// Give the owner dollars on the fork (set-up, not an owner transfer).
async fn give_owner_usdc(reader: &DynProvider) {
    let slot = alloy::primitives::keccak256(
        [
            Address::from_slice(&alloy::hex::decode(&OWNER[2..]).unwrap())
                .into_word()
                .as_slice(),
            U256::from(USDC_BALANCE_SLOT).to_be_bytes::<32>().as_slice(),
        ]
        .concat(),
    );
    let _: serde_json::Value = reader
        .raw_request(
            "anvil_setStorageAt".into(),
            (
                USDC,
                slot,
                alloy::primitives::B256::from(U256::from(10 * DOLLARS)),
            ),
        )
        .await
        .expect("set the owner's USDC");
    let usdc = IErc20::new(USDC.parse().unwrap(), reader);
    assert_eq!(
        usdc.balanceOf(OWNER.parse().unwrap()).call().await.unwrap(),
        U256::from(10 * DOLLARS)
    );
}

/// Approve the spending plan on the owner page. With ORBIT_E2E_SHOTS the
/// browser does it on the real page; otherwise the owner route is called
/// as the page calls it (owner token, same origin).
async fn approve_on_page(w: &Walk, plan: &serde_json::Value) -> serde_json::Value {
    let settings = {
        let mut s = Settings::load_from(&w.cfg).unwrap();
        // Fork harnesses skip the Terms like the access code.
        s.packages.terms_gate = false;
        s.state_dir = Some(w.state.clone());
        s.owner.token_file = w.state.join("owner-token");
        s.config_path = Some(w.cfg.clone());
        s
    };
    let service = orbit_mcp::tools::Service::new_cli(settings).await.unwrap();
    let port = orbit_mcp::owner::spawn(orbit_mcp::owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let base = format!("http://127.0.0.1:{port}");
    if let Ok(shots) = std::env::var("ORBIT_E2E_SHOTS") {
        let shots = PathBuf::from(shots);
        std::fs::create_dir_all(&shots).unwrap();
        let _ = std::fs::remove_file(shots.join("done"));
        std::fs::write(
            shots.join("ready.json"),
            serde_json::json!({"port": port, "token_file": w.state.join("owner-token")})
                .to_string(),
        )
        .unwrap();
        println!("owner page ready on port {port}; waiting for the browser");
        for _ in 0..1200 {
            if shots.join("done").exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    } else {
        let token = std::fs::read_to_string(w.state.join("owner-token")).unwrap();
        let client = reqwest::Client::new();
        let body = serde_json::json!({"digest": plan["digest"]}).to_string();
        // DIA-3418: the owner confirms with their wallet on the page.
        let key: alloy::signers::local::PrivateKeySigner = OWNER_KEY.parse().unwrap();
        let mut req = client
            .post(format!("{base}{}", orbit_mcp::owner::FUNDING_PLAN_APPROVE))
            .bearer_auth(token.trim())
            .header("origin", &base)
            .header("content-type", "application/json")
            .body(body.clone());
        match owner_sign::header_signed_by(
            &client,
            &base,
            &token,
            orbit_mcp::owner::FUNDING_PLAN_APPROVE,
            &body,
            &key,
        )
        .await
        {
            Ok(proof) => req = req.header(owner_sign::HEADER, proof),
            Err(v) if v["code"] == "owner_signature_not_needed" => {}
            Err(v) => panic!("the owner's question was refused: {v}"),
        }
        let r = req.send().await.unwrap();
        assert!(
            r.status().is_success(),
            "{}",
            r.text().await.unwrap_or_default()
        );
    }
    w.call("get_funding_plan", serde_json::json!({}))
        .await
        .expect("plan after approval")
}

#[tokio::test]
#[ignore = "spawns an anvil fork of Base — 0.1.4 acceptance"]
async fn two_transfers_one_signature_no_second_gas_ask() {
    walk_base(false).await;
}

/// The same walk with the spending plan approved from chat: the owner signs the plan through its
/// sign link, verified against the Safe's owners on chain.
#[tokio::test]
#[ignore = "spawns an anvil fork of Base — 0.1.4 acceptance"]
async fn two_transfers_with_the_plan_approved_from_chat() {
    walk_base(true).await;
}

async fn approve_from_chat(w: &Walk) -> serde_json::Value {
    let asked = w
        .call("present_funding_plan_for_signing", serde_json::json!({}))
        .await
        .expect("present the plan");
    assert_eq!(asked["status"], "needs_owner_signature", "{asked}");
    assert!(
        asked["signing_link"]
            .as_str()
            .unwrap_or_default()
            .contains("/sign#"),
        "{asked}"
    );
    // The reference alone approves nothing.
    let refused = w
        .call(
            "submit_funding_plan_signature",
            serde_json::json!({"confirm": asked["confirm"], "signature": ""}),
        )
        .await;
    assert!(refused.is_err(), "{refused:?}");
    let key: alloy::signers::local::PrivateKeySigner = OWNER_KEY.parse().unwrap();
    let sig = alloy::signers::Signer::sign_message(
        &key,
        asked["message_to_sign"].as_str().unwrap().as_bytes(),
    )
    .await
    .unwrap();
    w.call(
        "submit_funding_plan_signature",
        serde_json::json!({"confirm": asked["confirm"],
            "signature": format!("0x{}", alloy::hex::encode(sig.as_bytes()))}),
    )
    .await
    .expect("approve from chat")
}

async fn walk_base(chat: bool) {
    let w = start(&manifests()).await;
    let mut checks = vec![];
    let nonce0 = w.owner_nonce().await;
    give_owner_usdc(&w.reader).await;
    w.record_inputs().await;

    // The first run stops at the one gas figure.
    let first = w
        .call(
            "run_quick_setup",
            serde_json::json!({"owner_started": true, "chain": "base", "rpc": w.url}),
        )
        .await
        .expect("run 1");
    let st = w.status().await;
    let figure = st["operator_funding"]["send_amount"]
        .as_str()
        .map(str::to_string);
    check(
        &mut checks,
        "one_gas_figure",
        figure.is_some(),
        format!("send_amount={:?} next={}", figure, first["next"]),
    );
    let figure = wei_from_decimal(&figure.unwrap());

    // Transfer 1: exactly that figure, from the owner's wallet.
    w.owner_send(
        alloy::rpc::types::TransactionRequest::default()
            .from(OWNER.parse().unwrap())
            .to(w.operator)
            .value(figure),
    )
    .await;

    // Transfer 2: dollars to the Safe's address, before the Safe exists.
    let st = w.status().await;
    let predicted: Option<Address> = st["predicted_safe"]["address"]
        .as_str()
        .and_then(|a| a.parse().ok());
    check(
        &mut checks,
        "safe_address_shown_after_fees",
        predicted.is_some(),
        format!("{}", st["predicted_safe"]),
    );
    let predicted = predicted.expect("the Safe's address");
    let transfer = IErc20::transferCall {
        to: predicted,
        amount: U256::from(DOLLARS),
    };
    w.owner_send(
        alloy::rpc::types::TransactionRequest::default()
            .from(OWNER.parse().unwrap())
            .to(USDC.parse().unwrap())
            .input(alloy::sol_types::SolCall::abi_encode(&transfer).into()),
    )
    .await;

    // From here on nobody is asked for gas again.
    let mut gas_asks = vec![];
    let mut note = |label: &str, v: &serde_json::Value| {
        if let Some(ask) = asks_for_gas(v) {
            gas_asks.push(format!("{label}: {ask}"));
        }
    };
    let run2 = w
        .call(
            "run_quick_setup",
            serde_json::json!({"owner_started": true, "chain": "base", "rpc": w.url}),
        )
        .await
        .expect("run 2");
    note("run_quick_setup", &run2);
    let (machine, safe) = w.machine();
    check(
        &mut checks,
        "safe_at_shown_address",
        safe == predicted,
        format!("{safe} vs {predicted}"),
    );
    note("status after deploy", &w.status().await);

    for package in [corridor::STARTER_KIT, corridor::BASIC_OPS] {
        let r = w
            .call(
                "install_package",
                serde_json::json!({"safe": machine, "package_id": package}),
            )
            .await
            .expect("install");
        note("install_package", &r);
    }
    w.call(
        "select_setup_packages",
        serde_json::json!({"chain": "base",
        "package_ids": [corridor::STARTER_KIT, corridor::BASIC_OPS],
        "safe": machine, "expected_safe": safe.to_checksum(None),
            "expected_chain_id": 8453u64}),
    )
    .await
    .expect("select");
    let composition = w
        .call("compose_root", serde_json::json!({"safe": machine}))
        .await
        .expect("compose");
    note("compose_root", &composition);
    let generated = w
        .call(
            "generate_onboarding_batch",
            serde_json::json!({"safe": machine}),
        )
        .await
        .expect("generate");
    let sim = generated["sim"].to_string();
    check(
        &mut checks,
        "setup_batch_fork_verified",
        sim.starts_with("\"verified"),
        sim.chars().take(160).collect::<String>(),
    );

    // Step 3: the spending plan, approved once on the page.
    let plan = w
        .call("get_funding_plan", serde_json::json!({}))
        .await
        .expect("spending plan");
    let lines: Vec<String> = plan["networks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|n| {
            n["lines"]
                .as_array()
                .unwrap()
                .iter()
                .map(|l| l["id"].as_str().unwrap().to_string())
        })
        .collect();
    check(
        &mut checks,
        "spending_plan_lists_the_guardian",
        lines.iter().any(|l| l == "guardian:base"),
        format!("{lines:?}"),
    );
    let (approved, how) = if chat {
        (
            approve_from_chat(&w).await,
            "spending_plan_approved_from_chat",
        )
    } else {
        (
            approve_on_page(&w, &plan).await,
            "spending_plan_approved_on_page",
        )
    };
    check(
        &mut checks,
        how,
        approved["status"] == "active",
        format!("{}", approved["status"]),
    );

    // Signature: the owner's one approval of the setup; the agent sends it.
    let executed = w.sign_and_execute(&machine).await;
    check(
        &mut checks,
        "setup_executed_by_agent",
        executed["stage"] == "executed" && executed["status_ok"] == true,
        format!("gas_used={}", executed["gas_used"]),
    );

    // Orbit carries the plan out: the guardian's gas, no approval asked.
    let guardian_before = w.reader.get_balance(w.guardian).await.unwrap();
    let ran = w
        .call("run_funding_plan", serde_json::json!({}))
        .await
        .expect("run plan");
    println!("run_funding_plan: {}", ran["steps"]);
    println!("run_funding_plan (full): {ran}");
    if let Ok(audit) = std::fs::read_to_string(w.state.join("audit.jsonl")) {
        for l in audit
            .lines()
            .filter(|l| l.contains("guardian"))
            .rev()
            .take(6)
        {
            println!("audit: {}", l.chars().take(600).collect::<String>());
        }
    }
    // The transfer is submitted in this run and confirmed by the next (a
    // fork mines it once its state is fetched); the guardian holds its gas
    // before the first action.
    let mut guardian_after = w.reader.get_balance(w.guardian).await.unwrap();
    for _ in 0..120 {
        if guardian_after > guardian_before {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        guardian_after = w.reader.get_balance(w.guardian).await.unwrap();
    }
    let ran = if ran["steps"].to_string().contains("\"attempted\"") {
        let again = w
            .call("run_funding_plan", serde_json::json!({}))
            .await
            .expect("run plan again");
        println!("run_funding_plan (again): {}", again["steps"]);
        again
    } else {
        ran
    };
    let plan_after = w
        .call("get_funding_plan", serde_json::json!({}))
        .await
        .unwrap();
    check(
        &mut checks,
        "guardian_funded_under_the_plan",
        guardian_after > guardian_before && ran["stopped"].is_null(),
        format!(
            "{guardian_before} -> {guardian_after}; status={} stopped={} steps={} refused={}",
            plan_after["status"], plan_after["stopped"], ran["steps"], ran["refused"]
        ),
    );
    println!("spending plan lines: {}", plan_after["networks"]);
    let final_status = w.status().await;
    note("final status", &final_status);

    // Exactly two owner transactions; dollars in the Safe.
    let owner_txs = w.owner_nonce().await - nonce0;
    check(
        &mut checks,
        "exactly_two_owner_transfers",
        owner_txs == 2,
        format!("{owner_txs}"),
    );
    let dollars = IErc20::new(USDC.parse().unwrap(), &w.reader)
        .balanceOf(safe)
        .call()
        .await
        .unwrap();
    check(
        &mut checks,
        "dollars_in_the_safe",
        dollars == U256::from(DOLLARS),
        format!("{dollars}"),
    );
    check(
        &mut checks,
        "no_second_gas_ask",
        gas_asks.is_empty(),
        format!("{gas_asks:?}"),
    );
    let needs = final_status["operator_funding"]["known_shortfall_wei"]
        .as_str()
        .unwrap_or("0")
        .to_string();
    check(&mut checks, "agent_needs_no_more_gas", needs == "0", needs);

    let gaps: Vec<_> = checks
        .iter()
        .filter(|c| !c.ok)
        .map(|c| (c.id, c.detail.clone()))
        .collect();
    println!(
        "\n── two transfers scorecard: {}/{} ──",
        checks.len() - gaps.len(),
        checks.len()
    );
    assert!(gaps.is_empty(), "acceptance gaps: {gaps:?}");
}

/// A Safe whose setup finished with no permissions gets its first ones through Pending changes,
/// proven by the checkout's own fork simulation before anything is signed.
#[tokio::test]
#[ignore = "spawns an anvil fork of Base — 0.1.4 acceptance"]
async fn first_permissions_through_pending_changes() {
    let w = start(&manifests()).await;
    let mut checks = vec![];
    // The agent's gas here is set-up, not what this walk scores.
    let _: serde_json::Value = w
        .reader
        .raw_request(
            "anvil_setBalance".into(),
            (w.operator, U256::from(10u64).pow(U256::from(18u64))),
        )
        .await
        .unwrap();
    w.record_inputs().await;
    let run = w
        .call(
            "run_quick_setup",
            serde_json::json!({"owner_started": true, "chain": "base", "rpc": w.url}),
        )
        .await
        .expect("deploy");
    println!(
        "run_quick_setup: next={} stopped={}",
        run["next"], run["stopped"]
    );
    let (machine, safe) = w.machine();
    // Setup with no permissions: the one owner batch, with nothing composed.
    let expected_safe = safe.to_checksum(None);
    // Both packages are required on Base; selected and installed, but not
    // composed, so the one setup batch carries no permissions.
    for package in [corridor::STARTER_KIT, corridor::BASIC_OPS] {
        w.call(
            "install_package",
            serde_json::json!({"safe": machine, "package_id": package}),
        )
        .await
        .expect("install");
    }
    let selected = w
        .call(
            "select_setup_packages",
            serde_json::json!({"chain": "base",
            "package_ids": [corridor::STARTER_KIT, corridor::BASIC_OPS], "safe": machine,
            "expected_safe": expected_safe, "expected_chain_id": 8453u64}),
        )
        .await;
    println!(
        "select (not composed): {}",
        selected
            .as_ref()
            .map(|v| v.to_string())
            .unwrap_or_else(|e| e.clone())
            .chars()
            .take(300)
            .collect::<String>()
    );
    let generated = w
        .call(
            "generate_onboarding_batch",
            serde_json::json!({"safe": machine}),
        )
        .await;
    println!(
        "generate (no packages): {}",
        generated
            .as_ref()
            .map(|g| g["sim"].to_string())
            .unwrap_or_else(|e| e.clone())
    );
    let generated = generated.expect("setup batch without permissions");
    let calls = generated["calls"].to_string();
    check(
        &mut checks,
        "setup_batch_has_no_root",
        !calls.contains("setAllowedInstrRoot"),
        "first setup installs no permissions",
    );
    let executed = w.sign_and_execute(&machine).await;
    check(
        &mut checks,
        "setup_executed",
        executed["stage"] == "executed" && executed["status_ok"] == true,
        format!("{}", executed["stage"]),
    );
    // The page reads where setup stands (a new run here would compose the same update itself;
    // this leg is the owner page's own path).
    let status = w.status().await;
    println!("status after execution: current={}", status["current"]);

    // Pending changes, as the owner page drives it: draft, prepare.
    let module = Settings::load_from(&w.cfg).unwrap().machines[&machine].module;
    let id = serde_json::json!({"safe": machine, "expected_safe": safe, "expected_chain_id": 8453u64,
        "expected_module": module});
    let draft = w
        .call("get_checkout_draft", id.clone())
        .await
        .expect("draft");
    let mut add = id.clone();
    add["expected_revision"] = draft["revision"].clone();
    add["change"] = serde_json::json!({"kind": "add", "intent": {"kind": "permission_root",
        "gas_top_up_revision": null, "erc20_allowlist_revision": null,
        "package_ids": [corridor::STARTER_KIT, corridor::BASIC_OPS]}});
    let staged = w.call("update_checkout_draft", add).await;
    println!(
        "update_checkout_draft: {}",
        staged
            .as_ref()
            .map(|v| v.to_string())
            .unwrap_or_else(|e| e.clone())
            .chars()
            .take(600)
            .collect::<String>()
    );
    let staged = staged.expect("the page stages the first permissions");
    let mut prepare = id.clone();
    prepare["revision"] = staged["revision"].clone();
    prepare["digest"] = staged["digest"].clone();
    let prepared = w.call("prepare_checkout", prepare).await;
    let text = prepared
        .as_ref()
        .map(|v| v.to_string())
        .unwrap_or_else(|e| e.clone());
    println!(
        "prepare_checkout: {}",
        text.chars().take(1200).collect::<String>()
    );
    check(
        &mut checks,
        "pending_changes_prepared_from_zero",
        prepared.is_ok(),
        text.chars().take(300).collect::<String>(),
    );
    let sim = prepared
        .as_ref()
        .ok()
        .map(|p| p.to_string())
        .unwrap_or_default();
    check(
        &mut checks,
        "checkout_fork_simulation_verified",
        // prepare_checkout answers only after the combined batch applied on
        // a Base fork as the Safe and its post-state was proven.
        prepared.is_ok() && sim.contains("setAllowedInstrRoot"),
        format!(
            "prepared with its fork proof; keys: {:?}",
            prepared
                .as_ref()
                .ok()
                .and_then(|p| p.as_object())
                .map(|o| o.keys().cloned().collect::<Vec<_>>())
        ),
    );
    let gaps: Vec<_> = checks
        .iter()
        .filter(|c| !c.ok)
        .map(|c| (c.id, c.detail.clone()))
        .collect();
    println!(
        "\n── #171 scorecard: {}/{} ──",
        checks.len() - gaps.len(),
        checks.len()
    );
    assert!(gaps.is_empty(), "acceptance gaps: {gaps:?}");
}
