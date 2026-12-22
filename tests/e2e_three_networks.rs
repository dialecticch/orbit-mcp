//! On forks of Base, Ethereum and HyperEVM: a fresh owner sends gas once (on
//! Base) and dollars once (to the Safe on Base). The one spending plan,
//! approved once from chat through its sign link, carries the agent's gas to
//! Ethereum and HyperEVM through Relay, one route each, with headroom over the
//! network's whole setup need. Each network then takes one owner signature, and
//! its guardian is funded under the plan before the first action.
//!
//! Harness boundaries:
//! - Relay's quotes come from the live API, and each deposit is simulated and
//!   sent on the Base fork. Relay doesn't fill on a fork, so the harness
//!   credits each destination with the minimum the route allows (its target
//!   balance), the worst case Relay may deliver. The route record is left
//!   alone, so the plan line confirms it the way it would after a real fill.
//! - The fixture curator (test key pinned in this scratch config only) serves
//!   the signed catalog, including the Gas Top Up routes.
//! - No tx-service: setup batches are signed and executed headlessly.
//!
//! Run (isolated HOME/state, dead tx-service, Base Anvil and python3):
//!   ORBIT_E2E_BASE_ANVIL=<path> ORBIT_TX_SERVICE_URL=http://127.0.0.1:9 \
//!   ORBIT_E2E_RPC_BASE=<archive> ORBIT_E2E_RPC_MAINNET=<archive> \
//!   ORBIT_E2E_RPC_HYPEREVM=https://rpc.hyperliquid.xyz/evm \
//!   cargo test --test e2e_three_networks --features write -- --ignored --nocapture
#![cfg(feature = "write")]

use std::path::{Path, PathBuf};

use alloy::primitives::{Address, U256};
use alloy::providers::{DynProvider, Provider, ProviderBuilder};
use orbit_mcp::settings::Settings;

const MODULE_WAIT_S: u64 = 120;
const OWNER: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";
const OWNER_KEY: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
const USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
const USDC_BALANCE_SLOT: u64 = 9;
const DOLLARS: u64 = 100_000_000;
const LATER: [&str; 2] = ["mainnet", "hyperevm"];

alloy::sol! {
    #[sol(rpc)]
    interface IErc20 {
        function balanceOf(address) external view returns (uint256);
        function transfer(address to, uint256 amount) external returns (bool);
    }
}

fn rpc_for(chain: &str) -> String {
    let (var, default) = match chain {
        "base" => ("ORBIT_E2E_RPC_BASE", "https://base.gateway.tenderly.co"),
        "mainnet" => (
            "ORBIT_E2E_RPC_MAINNET",
            "https://mainnet.gateway.tenderly.co",
        ),
        _ => ("ORBIT_E2E_RPC_HYPEREVM", "https://rpc.hyperliquid.xyz/evm"),
    };
    std::env::var(var).unwrap_or_else(|_| default.into())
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
    id: String,
    ok: bool,
}
fn check(checks: &mut Vec<Check>, id: impl Into<String>, ok: bool, detail: impl Into<String>) {
    let (id, detail) = (id.into(), detail.into());
    println!(
        "  {} {id} — {}",
        if ok { "OK " } else { "GAP" },
        detail.chars().take(600).collect::<String>()
    );
    checks.push(Check { id, ok });
}

fn asks_for_gas(v: &serde_json::Value) -> Option<String> {
    let text = v.to_string();
    for needle in [
        "to your agent's wallet: 0x",
        "Show tell_the_user exactly as written: it asks for",
        "add gas to your agent",
        "Send gas to",
        "needs ETH for gas",
        "needs HYPE",
    ] {
        if let Some(at) = text.find(needle) {
            let from = at.saturating_sub(160);
            return Some(text[from..(at + 120).min(text.len())].to_string());
        }
    }
    None
}

fn wei_from_decimal(s: &str) -> U256 {
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    let mut frac = frac.to_string();
    while frac.len() < 18 {
        frac.push('0');
    }
    U256::from_str_radix(whole, 10).unwrap() * U256::from(10u64).pow(U256::from(18u64))
        + U256::from_str_radix(&frac[..18], 10).unwrap()
}

fn u(v: &serde_json::Value) -> U256 {
    v.as_str()
        .and_then(|s| match s.strip_prefix("0x") {
            Some(h) => U256::from_str_radix(h, 16).ok(),
            None => U256::from_str_radix(s, 10).ok(),
        })
        .unwrap_or_default()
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

struct Net {
    _anvil: alloy::node_bindings::AnvilInstance,
    url: String,
    reader: DynProvider,
}

struct Walk {
    _dir: tempfile::TempDir,
    _curator: Curator,
    state: PathBuf,
    cfg: PathBuf,
    nets: std::collections::BTreeMap<&'static str, Net>,
    operator: Address,
    guardian: Address,
}

impl Walk {
    async fn call(&self, tool: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
        call(&self.cfg, &self.state, tool, args).await
    }
    fn net(&self, chain: &str) -> &Net {
        &self.nets[chain]
    }
    async fn status(&self, chain: &str) -> serde_json::Value {
        self.call("get_onboarding_status", serde_json::json!({"chain": chain}))
            .await
            .expect("status")
    }
    async fn owner_send(&self, chain: &str, tx: alloy::rpc::types::TransactionRequest) {
        let r = &self.net(chain).reader;
        let hash: alloy::primitives::B256 = r
            .raw_request("eth_sendTransaction".into(), (tx,))
            .await
            .expect("owner transfer");
        for _ in 0..120 {
            let receipt: serde_json::Value = r
                .raw_request("eth_getTransactionReceipt".into(), (hash,))
                .await
                .expect("receipt");
            if !receipt.is_null() {
                assert_eq!(receipt["status"], "0x1", "owner transfer reverted");
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        panic!("owner transfer never mined");
    }
    async fn owner_nonce(&self, chain: &str) -> u64 {
        self.net(chain)
            .reader
            .get_transaction_count(OWNER.parse().unwrap())
            .await
            .unwrap()
    }
    fn machine(&self, chain: &str) -> Option<(String, Address)> {
        let loaded = Settings::load_from(&self.cfg).ok()?;
        loaded
            .machines
            .iter()
            .find(|(n, m)| *n != "my-safe" && m.chain == chain && !m.safe.is_zero())
            .map(|(n, m)| (n.clone(), m.safe))
    }
    async fn sign_and_execute(&self, machine: &str) -> Result<serde_json::Value, String> {
        let presented = self
            .call(
                "present_batch_for_signing",
                serde_json::json!({"safe": machine}),
            )
            .await?;
        let key: alloy::signers::local::PrivateKeySigner = OWNER_KEY.parse().unwrap();
        let digest = alloy::hex::decode(
            presented["digest"]
                .as_str()
                .unwrap_or_default()
                .trim_start_matches("0x"),
        )
        .map_err(|e| e.to_string())?;
        let sig = alloy::signers::Signer::sign_message(&key, &digest)
            .await
            .unwrap();
        self.call(
            "submit_batch_signature",
            serde_json::json!({"presentation_id": presented["presentation_id"],
                "signature": format!("0x{}", alloy::hex::encode(sig.as_bytes()))}),
        )
        .await
    }
}

async fn start() -> Walk {
    start_on(&["base", "mainnet", "hyperevm"], None).await
}

/// A blank Orbit on forks of `chains` (Base first). Chains left out are not
/// configured at all.
async fn start_on(chains: &[&'static str], curator: Option<(Curator, String)>) -> Walk {
    let dir = tempfile::Builder::new()
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    let state = dir.path().to_path_buf();
    unsafe {
        std::env::set_var("ORBIT_STATE_DIR", &state);
        std::env::set_var("ORBIT_TX_SERVICE_URL", "http://127.0.0.1:9");
    }
    let mut nets = std::collections::BTreeMap::new();
    for &chain in chains {
        let anvil = alloy::node_bindings::Anvil::new()
            .fork(rpc_for(chain))
            .try_spawn()
            .unwrap_or_else(|e| panic!("anvil fork of {chain}: {e}"));
        let url = anvil.endpoint();
        let reader = ProviderBuilder::new()
            .connect_http(url.parse().unwrap())
            .erased();
        nets.insert(
            chain,
            Net {
                _anvil: anvil,
                url,
                reader,
            },
        );
    }
    let (curator, pin) = match curator {
        Some(c) => c,
        None => {
            let c = fixture_curator();
            unsafe { std::env::set_var("ORBIT_TEST_CURATOR_URL", &c.url) };
            (c, test_curator_address())
        }
    };
    let cfg = state.join("config.toml");
    let anvil_path = std::env::var("ORBIT_E2E_BASE_ANVIL")
        .expect("ORBIT_E2E_BASE_ANVIL: Orbit's own Base simulation");
    std::fs::write(
        &cfg,
        format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[owner]
port = 0
token_file = "{token}"

[rpc_urls]
{rpcs}

[packages]
# The access-code gate is the product default; these fresh-install
# harnesses test setup, not the gate (tests/access_code_gate.rs does).
private_beta = false
catalog_url = "{cat}/v1/catalog"
dir = "{pkgs}"

[packages.trusted_curators]
dialectic = "{pin}"

[fork]
base_anvil_path = {anvil}

[safes.my-safe]
chain = "base"
safe = "0x0000000000000000000000000000000000000000"
module = "0x0000000000000000000000000000000000000000"
default_context = true
"#,
            db = state.join("t.db").display(),
            audit = state.join("audit.jsonl").display(),
            token = state.join("owner-token").display(),
            rpcs = nets
                .iter()
                .map(|(c, n)| format!("{c} = \"{}\"", n.url))
                .collect::<Vec<_>>()
                .join("\n"),
            cat = curator.url,
            pkgs = state.join("packages").display(),
            pin = pin,
            anvil = serde_json::to_string(&anvil_path).unwrap(),
        ),
    )
    .unwrap();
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
    let (download_id, _backup) = orbit_mcp::recovery::download(&state).expect("download");
    orbit_mcp::recovery::acknowledge(&state, &download_id).expect("acknowledge");
    Walk {
        _dir: dir,
        _curator: curator,
        state,
        cfg,
        nets,
        operator,
        guardian,
    }
}

async fn give_owner_usdc(reader: &DynProvider) {
    let slot = alloy::primitives::keccak256(
        [
            OWNER.parse::<Address>().unwrap().into_word().as_slice(),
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
        .expect("owner USDC");
}

/// The harness stands in for Relay's fill: the destination is credited with
/// the route's minimum (its target balance), the worst case Relay may deliver.
/// The route record is left alone, so the plan line stays "being confirmed".
async fn deliver_routes(w: &Walk, checks: &mut Vec<Check>) {
    let dir = w.state.join("gas-route");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(rec) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        if rec["sent"].is_null() || rec["sent"]["resolved"] == true {
            continue;
        }
        let chain = match rec["plan"]["to_chain_id"].as_u64() {
            Some(1) => "mainnet",
            Some(999) => "hyperevm",
            other => {
                println!("  (route to {other:?} not credited)");
                continue;
            }
        };
        let recipient: Address = rec["plan"]["recipient"]
            .as_str()
            .unwrap_or_default()
            .parse()
            .unwrap_or_default();
        let target = u(&rec["plan"]["recipient_floor"]);
        let r = &w.net(chain).reader;
        let have = r.get_balance(recipient).await.unwrap_or_default();
        let credit = target.max(have);
        let _: serde_json::Value = r
            .raw_request(
                "anvil_setBalance".into(),
                (recipient, format!("{credit:#x}")),
            )
            .await
            .expect("credit the destination");
        check(
            checks,
            format!("route_delivered_{chain}"),
            !target.is_zero(),
            format!("credited {recipient} on {chain} to {credit} (reviewed target {target})"),
        );
    }
}

/// Orbit's own answer when no price can be had for now: the only one after which this walk waits, as
/// the answer tells the user to. Any other refusal fails the walk.
fn asks_for_a_minute(answer: &str) -> bool {
    answer.contains("Orbit couldn't get a price for") && answer.contains("Try again in a minute.")
}

/// The minute the answer asks for, once for the plan and once for its run, plain in the log.
async fn a_minute_later(call: &str, answer: &str) {
    println!("WAITED A MINUTE, then asked {call} once more. The answer was: {answer}");
    tokio::time::sleep(std::time::Duration::from_secs(62)).await;
}

#[tokio::test]
#[ignore = "spawns anvil forks of Base, Ethereum and HyperEVM — 0.1.4 acceptance"]
async fn three_networks_two_transfers_one_plan_one_signature_each() {
    let w = start().await;
    let mut checks = vec![];
    let nonces0: Vec<u64> = futures::future::join_all(
        ["base", "mainnet", "hyperevm"]
            .iter()
            .map(|c| w.owner_nonce(c)),
    )
    .await;
    give_owner_usdc(&w.net("base").reader).await;
    w.call(
        "record_quick_setup_inputs",
        serde_json::json!({"chain": "base", "signers": [OWNER], "threshold": 1, "tier": "free",
            "module_cooldown_seconds": MODULE_WAIT_S}),
    )
    .await
    .expect("inputs");

    // ── 1. One gas figure on Base, covering every network ────────────────
    let first = w
        .call(
            "run_quick_setup",
            serde_json::json!({"owner_started": true, "chain": "base", "rpc": w.net("base").url}),
        )
        .await
        .expect("run 1");
    let st = w.status("base").await;
    let figure = st["operator_funding"]["send_amount"]
        .as_str()
        .map(str::to_string);
    check(
        &mut checks,
        "one_gas_figure_on_base",
        figure.is_some(),
        format!("send_amount={figure:?} next={}", first["next"]),
    );
    println!("operator_funding: {}", st["operator_funding"]);
    for chain in LATER {
        let later = w.status(chain).await;
        println!(
            "{chain} operator_funding (before): {}",
            later["operator_funding"]
        );
    }
    let later_row = st["operator_funding"]["components"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["name"] == "later_chains_gas")
        .cloned()
        .unwrap_or_default();
    check(
        &mut checks,
        "figure_covers_ethereum_and_hyperevm",
        later_row["amount_wei"].is_string(),
        later_row.to_string(),
    );
    let figure = wei_from_decimal(&figure.expect("a gas figure"));
    w.owner_send(
        "base",
        alloy::rpc::types::TransactionRequest::default()
            .from(OWNER.parse().unwrap())
            .to(w.operator)
            .value(figure),
    )
    .await;
    let st = w.status("base").await;
    let predicted: Address = st["predicted_safe"]["address"]
        .as_str()
        .and_then(|a| a.parse().ok())
        .expect("the Safe's address");
    let transfer = IErc20::transferCall {
        to: predicted,
        amount: U256::from(DOLLARS),
    };
    w.owner_send(
        "base",
        alloy::rpc::types::TransactionRequest::default()
            .from(OWNER.parse().unwrap())
            .to(USDC.parse().unwrap())
            .input(alloy::sol_types::SolCall::abi_encode(&transfer).into()),
    )
    .await;

    // ── 2. Base: deploy, setup batch, plan approved once from chat ───────
    let mut gas_asks = vec![];
    let run2 = w
        .call(
            "run_quick_setup",
            serde_json::json!({"owner_started": true, "chain": "base", "rpc": w.net("base").url}),
        )
        .await
        .expect("run 2");
    if let Some(a) = asks_for_gas(&run2) {
        gas_asks.push(format!("base run 2: {a}"));
    }
    let (machine, safe) = w.machine("base").expect("Base Safe configured");
    check(
        &mut checks,
        "base_safe_at_shown_address",
        safe == predicted,
        format!("{safe}"),
    );
    for package in ["dialectic/starter-kit", "dialectic/basic-ops-subscribe"] {
        if let Err(e) = w
            .call(
                "install_package",
                serde_json::json!({"safe": machine, "package_id": package}),
            )
            .await
        {
            println!("  install {package}: {e}");
        }
    }
    if let Err(e) = w
        .call(
            "select_setup_packages",
            serde_json::json!({"chain": "base",
                "package_ids": ["dialectic/starter-kit", "dialectic/basic-ops-subscribe"],
                "safe": machine, "expected_safe": safe.to_checksum(None),
                    "expected_chain_id": 8453u64}),
        )
        .await
    {
        println!("  select: {e}");
    }
    if let Err(e) = w
        .call("compose_root", serde_json::json!({"safe": machine}))
        .await
    {
        println!("  compose: {e}");
    }
    let generated = w
        .call(
            "generate_onboarding_batch",
            serde_json::json!({"safe": machine}),
        )
        .await;
    check(
        &mut checks,
        "base_setup_batch_generated",
        generated.is_ok(),
        format!("{:?}", generated.as_ref().map(|g| g["sim"].clone())),
    );

    let mut plan = w.call("get_funding_plan", serde_json::json!({})).await;
    if let Err(e) = &plan
        && asks_for_a_minute(e)
    {
        a_minute_later("get_funding_plan", e).await;
        plan = w.call("get_funding_plan", serde_json::json!({})).await;
    }
    let plan = match plan {
        Ok(p) => p,
        Err(e) => {
            check(&mut checks, "funding_plan_made", false, e);
            serde_json::Value::Null
        }
    };
    println!("plan networks: {}", plan["networks"]);
    let lines: Vec<serde_json::Value> = plan["networks"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|n| n["lines"].as_array().cloned().unwrap_or_default())
        .collect();
    let ids: Vec<String> = lines
        .iter()
        .filter_map(|l| l["id"].as_str().map(str::to_string))
        .collect();
    for chain in LATER {
        let routes: Vec<&serde_json::Value> = lines
            .iter()
            .filter(|l| l["id"] == format!("gas_route:{chain}"))
            .collect();
        check(
            &mut checks,
            format!("plan_has_one_route_to_{chain}"),
            routes.len() == 1,
            format!("{ids:?}"),
        );
    }
    // Approved once, from chat, through the sign link.
    let approved = async {
        let asked = w
            .call("present_funding_plan_for_signing", serde_json::json!({}))
            .await?;
        let key: alloy::signers::local::PrivateKeySigner = OWNER_KEY.parse().unwrap();
        let sig = alloy::signers::Signer::sign_message(
            &key,
            asked["message_to_sign"]
                .as_str()
                .unwrap_or_default()
                .as_bytes(),
        )
        .await
        .unwrap();
        w.call(
            "submit_funding_plan_signature",
            serde_json::json!({"confirm": asked["confirm"],
                "signature": format!("0x{}", alloy::hex::encode(sig.as_bytes()))}),
        )
        .await
    }
    .await;
    check(
        &mut checks,
        "plan_approved_once_from_chat",
        approved.as_ref().is_ok_and(|a| a["status"] == "active"),
        format!("{:?}", approved.as_ref().map(|a| a["status"].clone())),
    );
    let executed = w.sign_and_execute(&machine).await;
    check(
        &mut checks,
        "base_one_signature_executed",
        executed.as_ref().is_ok_and(|e| e["stage"] == "executed"),
        format!("{:?}", executed.as_ref().map(|e| e["stage"].clone())),
    );
    // The agent activates the executed setup, as its status asks.
    let after = w.status("base").await;
    println!("  base next after setup: {}", after["next"]);
    let rerun = w
        .call(
            "run_quick_setup",
            serde_json::json!({"owner_started": true, "chain": "base", "rpc": w.net("base").url, "safe": machine}),
        )
        .await;
    println!(
        "  base run after setup: {:?}",
        rerun.as_ref().map(|r| r["next"].clone())
    );
    let _ = w
        .call("verify_setup", serde_json::json!({"safe": machine}))
        .await;

    // ── 3. The plan carries gas: guardian on Base, one route per network ─
    let mut route_needs = std::collections::BTreeMap::new();
    for chain in LATER {
        if let Ok(st) = w
            .call("get_onboarding_status", serde_json::json!({"chain": chain}))
            .await
        {
            route_needs.insert(chain, st["operator_funding"].clone());
        }
    }
    let ran = w.call("run_funding_plan", serde_json::json!({})).await;
    println!(
        "run_funding_plan 1: {:?}",
        ran.as_ref().map(|r| r["steps"].clone())
    );
    let first_run = match &ran {
        Ok(r) => r["steps"].to_string(),
        Err(e) => e.to_string(),
    };
    if asks_for_a_minute(&first_run) {
        a_minute_later("run_funding_plan", &first_run).await;
    } else {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
    let ran2 = w.call("run_funding_plan", serde_json::json!({})).await;
    println!(
        "run_funding_plan 2: {:?}",
        ran2.as_ref().map(|r| r["steps"].clone())
    );
    deliver_routes(&w, &mut checks).await;
    let ran3 = w.call("run_funding_plan", serde_json::json!({})).await;
    println!(
        "run_funding_plan 3: {:?}",
        ran3.as_ref().map(|r| r["steps"].clone())
    );
    let route_files = std::fs::read_dir(w.state.join("gas-route"))
        .map(|d| d.flatten().count())
        .unwrap_or(0);
    println!("route records: {route_files}");

    // ── 4. Ethereum and HyperEVM: no gas ask, one signature each ─────────
    for chain in LATER {
        // Added from the Base Safe, as Manage does.
        let context = w
            .call(
                "get_add_chain_context",
                serde_json::json!({"source_safe": machine, "chain": chain}),
            )
            .await;
        if let Err(e) = &context {
            println!("  {chain} add context: {e}");
        }
        let revision = context
            .as_ref()
            .map(|c| c["revision"].clone())
            .unwrap_or_default();
        let inputs = w
            .call(
                "record_quick_setup_inputs",
                serde_json::json!({"chain": chain, "signers": [OWNER], "threshold": 1,
                    "module_cooldown_seconds": MODULE_WAIT_S,
                    "setup_plan": {"package_ids": ["dialectic/starter-kit"]},
                    "expected_chain_id": orbit_mcp::chain::chain_id_for(chain),
                        "source_safe": machine, "expected_source_safe": safe.to_checksum(None),
                        "expected_source_chain_id": 8453u64, "context_revision": revision}),
            )
            .await;
        if let Err(e) = &inputs {
            println!("  {chain} inputs: {e}");
        }
        // The context moves once the inputs are recorded: read it again.
        let revision = w
            .call(
                "get_add_chain_context",
                serde_json::json!({"source_safe": machine, "chain": chain}),
            )
            .await
            .map(|c| c["revision"].clone())
            .unwrap_or(revision);
        let mut runs = vec![];
        for n in 0..6 {
            let r = w
                .call(
                    "run_quick_setup",
                    serde_json::json!({"chain": chain, "rpc": w.net(chain).url,
                        "expected_chain_id": orbit_mcp::chain::chain_id_for(chain),
                            "source_safe": machine, "expected_source_safe": safe.to_checksum(None),
                            "expected_source_chain_id": 8453u64, "context_revision": revision.clone()}),
                )
                .await;
            if let Ok(v) = &r
                && let Some(a) = asks_for_gas(v)
            {
                gas_asks.push(format!("{chain} run {n}: {a}"));
            }
            runs.push(
                r.as_ref()
                    .map(|v| v["next"].clone())
                    .unwrap_or_else(|e| serde_json::json!(e)),
            );
            if w.machine(chain).is_some() {
                break;
            }
            // The agent follows the run's next step: the plan carries gas.
            if r.as_ref().is_ok_and(|v| {
                let next = v["next"].to_string();
                next.contains("run_funding_plan") || next.contains("get_gas_send_status")
            }) {
                for _ in 0..2 {
                    let ran = w.call("run_funding_plan", serde_json::json!({})).await;
                    println!(
                        "  {chain} plan run: {:?}",
                        ran.as_ref().map(|r| r["steps"].clone())
                    );
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                }
                deliver_routes(&w, &mut checks).await;
            }
        }
        println!("  {chain} runs: {runs:?}");
        // Once the plan's one route has delivered: nothing more is needed.
        let st = w.status(chain).await;
        let short = st["operator_funding"]["known_shortfall_wei"]
            .as_str()
            .unwrap_or("0")
            .to_string();
        let have = w
            .net(chain)
            .reader
            .get_balance(w.operator)
            .await
            .unwrap_or_default();
        check(
            &mut checks,
            format!("{chain}_route_covers_the_whole_need"),
            short == "0",
            format!(
                "operator holds {have}; shortfall {short}; need before route: {}",
                route_needs.get(chain).cloned().unwrap_or_default()
            ),
        );

        let Some((m, _)) = w.machine(chain) else {
            check(
                &mut checks,
                format!("{chain}_safe_deployed"),
                false,
                format!("{runs:?}"),
            );
            continue;
        };
        check(
            &mut checks,
            format!("{chain}_safe_deployed"),
            true,
            m.clone(),
        );
        let later_safe = w.machine(chain).map(|(_, a)| a).unwrap_or_default();
        if let Err(e) = w
            .call(
                "install_package",
                serde_json::json!({"safe": m, "package_id": "dialectic/starter-kit"}),
            )
            .await
        {
            println!("  {chain} install: {e}");
        }
        if let Err(e) = w
            .call(
                "select_setup_packages",
                serde_json::json!({"chain": chain, "package_ids": ["dialectic/starter-kit"],
                    "safe": m, "expected_safe": later_safe.to_checksum(None),
                        "expected_chain_id": orbit_mcp::chain::chain_id_for(chain)}),
            )
            .await
        {
            println!("  {chain} select: {e}");
        }
        if let Err(e) = w.call("compose_root", serde_json::json!({"safe": m})).await {
            println!("  {chain} compose: {e}");
        }
        let generated = w
            .call("generate_onboarding_batch", serde_json::json!({"safe": m}))
            .await;
        if let Err(e) = &generated {
            println!("  {chain} generate: {e}");
        }
        let executed = w.sign_and_execute(&m).await;
        check(
            &mut checks,
            format!("{chain}_one_signature_executed"),
            executed.as_ref().is_ok_and(|e| e["stage"] == "executed"),
            format!("{:?}", executed.as_ref().map(|e| e["stage"].clone())),
        );
        let _ = w
            .call(
                "run_quick_setup",
                serde_json::json!({"chain": chain, "rpc": w.net(chain).url, "safe": m}),
            )
            .await;
        let _ = w.call("verify_setup", serde_json::json!({"safe": m})).await;
    }

    // ── 5. Protection before the first action, on every network ──────────
    for _ in 0..3 {
        let _ = w.call("run_funding_plan", serde_json::json!({})).await;
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    let plan_after = w
        .call("get_funding_plan", serde_json::json!({}))
        .await
        .unwrap_or_default();
    println!("plan after: {}", plan_after["networks"]);
    for chain in ["base", "mainnet", "hyperevm"] {
        let guardian = w
            .net(chain)
            .reader
            .get_balance(w.guardian)
            .await
            .unwrap_or_default();
        check(
            &mut checks,
            format!("{chain}_guardian_funded"),
            !guardian.is_zero(),
            format!("{guardian}"),
        );
    }

    // ── 6. The owner's whole part ────────────────────────────────────────
    let nonces1: Vec<u64> = futures::future::join_all(
        ["base", "mainnet", "hyperevm"]
            .iter()
            .map(|c| w.owner_nonce(c)),
    )
    .await;
    check(
        &mut checks,
        "exactly_two_owner_transfers_all_on_base",
        nonces1[0] - nonces0[0] == 2 && nonces1[1] == nonces0[1] && nonces1[2] == nonces0[2],
        format!("{nonces0:?} -> {nonces1:?}"),
    );
    check(
        &mut checks,
        "no_second_gas_ask",
        gas_asks.is_empty(),
        format!("{gas_asks:?}"),
    );

    let gaps: Vec<_> = checks
        .iter()
        .filter(|c| !c.ok)
        .map(|c| c.id.clone())
        .collect();
    println!(
        "\n── three networks scorecard: {}/{} ──",
        checks.len() - gaps.len(),
        checks.len()
    );
    assert!(gaps.is_empty(), "acceptance gaps: {gaps:?}");
}

// ═══════════════════════════════════════════════════════════════════════════
// First-time-setup walk.
//
// One blank user, start to finish, on forks of Base and HyperEVM:
//   empty HOME/config → a Base Safe → packages → agent rules signed → setup
//   batch signed → a small swap → one package removed → the plan paid for →
//   HyperEVM added with perps → one package updated → a CCTP bridge
//   Base→HyperEVM, claimed by a separate fresh one-shot process → the
//   Hyperliquid signer, the owner's small extra batch after the first deposit
//   → a perp order with stop-loss and take-profit, up to the signed order.
//
// Owner signatures: the owner's wallet is anvil key 0 (it owns the Safe from
// creation), so each signature is a real one over what Orbit presented.
// Services a fork doesn't cover are stood in for, never hit live:
//   - curator: the fixture curator (tests/fixtures/curator, test key pinned in
//     this scratch config only); a second one on `hl016-market` stands for
//     the curator publishing hyperliquid-perps 0.1.6;
//   - Safe transaction service: a dead loopback port;
//   - the gas tap / Relay: the operator's HyperEVM gas is credited on the
//     fork (three_networks above covers the live Relay route);
//   - Hyperliquid Core: a loopback info mock (ORBIT_HYPERLIQUID_INFO_URL);
//   - Circle's attestation service: none (see the claim step).
// Kyber's quote for the swap is the one live call; the swap then runs on the
// fork's real pools.
//
// Each step prints its result and its time. A step marked expected-to-fail
// never reddens this test, and prints XPASS once it passes (then drop the mark).
//
// Run (isolated HOME/state, dead tx-service, Base Anvil and python3):
//   ORBIT_E2E_BASE_ANVIL=<path> cargo test --test e2e_three_networks \
//     --features write beta_first_time_setup_walk -- --ignored --nocapture
// ═══════════════════════════════════════════════════════════════════════════

#[cfg(feature = "acceptance-fixtures")]
mod beta {
    use super::*;

    const WETH_BASE: &str = "0x4200000000000000000000000000000000000006";

    #[derive(PartialEq)]
    enum Mark {
        /// Must pass.
        Required,
        /// Known to fail; the reason is named.
        ExpectedFail(&'static str),
    }

    struct StepRow {
        id: &'static str,
        ok: bool,
        mark: Mark,
        secs: f64,
        detail: String,
    }

    #[derive(Default)]
    struct Steps {
        rows: Vec<StepRow>,
    }

    impl Steps {
        fn record(
            &mut self,
            id: &'static str,
            mark: Mark,
            started: std::time::Instant,
            ok: bool,
            detail: impl Into<String>,
        ) {
            let secs = started.elapsed().as_secs_f64();
            let detail: String = detail.into();
            let tag = match (&mark, ok) {
                (Mark::Required, true) => "PASS ",
                (Mark::Required, false) => "FAIL ",
                (Mark::ExpectedFail(_), false) => "XFAIL",
                (Mark::ExpectedFail(_), true) => "XPASS",
            };
            println!(
                "  [{tag}] {id} ({secs:.1}s) — {}",
                detail.chars().take(1500).collect::<String>()
            );
            self.rows.push(StepRow {
                id,
                ok,
                mark,
                secs,
                detail,
            });
        }
        fn print(&self) {
            println!("\n── beta first-time setup: step, result, time ──");
            for r in &self.rows {
                let res = match (&r.mark, r.ok) {
                    (Mark::Required, true) => "PASS".to_string(),
                    (Mark::Required, false) => "FAIL".to_string(),
                    (Mark::ExpectedFail(lane), false) => format!("XFAIL (waits on {lane})"),
                    (Mark::ExpectedFail(lane), true) => {
                        format!("XPASS ({lane} landed: drop the mark)")
                    }
                };
                println!("  {:<40} {:<36} {:>7.1}s", r.id, res, r.secs);
            }
            let total: f64 = self.rows.iter().map(|r| r.secs).sum();
            println!("  {:<40} {:<36} {:>7.1}s", "total", "", total);
        }
        fn failed(&self) -> Vec<String> {
            self.rows
                .iter()
                .filter(|r| r.mark == Mark::Required && !r.ok)
                .map(|r| format!("{}: {}", r.id, head_and_tail(&r.detail)))
                .collect()
        }
    }

    /// A failed step's detail for the panic message: its head and its tail,
    /// since an RPC error's cause sits at the end.
    fn head_and_tail(detail: &str) -> String {
        const KEEP: usize = 300;
        let chars: Vec<char> = detail.chars().collect();
        if chars.len() <= 2 * KEEP {
            return detail.to_string();
        }
        let head: String = chars[..KEEP].iter().collect();
        let tail: String = chars[chars.len() - KEEP..].iter().collect();
        format!("{head} … {tail}")
    }

    /// A chat: one long-running stdio MCP server (`orbit-mcp`), as an agent app
    /// runs it, on this walk's HOME, config and state.
    struct Chat {
        child: std::process::Child,
        stdin: std::process::ChildStdin,
        rx: std::sync::mpsc::Receiver<serde_json::Value>,
        next_id: u64,
    }

    impl Drop for Chat {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    impl Chat {
        fn open(w: &Walk, home: &Path) -> Chat {
            use std::io::{BufRead, Write};
            // The chat subprocess reads the Terms acceptance from state.
            orbit_mcp::terms::accept(
                &w.state,
                orbit_mcp::terms::VERSION,
                &orbit_mcp::terms::text_hash(),
                orbit_mcp::terms::Method::Agent,
                0,
            )
            .unwrap();
            let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
                .env("HOME", home)
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env("ORBIT_STATE_DIR", &w.state)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("orbit-mcp starts");
            let mut stdin = child.stdin.take().unwrap();
            let stdout = child.stdout.take().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(stdout).lines() {
                    let Ok(line) = line else { return };
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line)
                        && tx.send(v).is_err()
                    {
                        return;
                    }
                }
            });
            writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05","capabilities":{{}},"clientInfo":{{"name":"beta-walk","version":"0"}}}}}}"#).unwrap();
            let init = rx
                .recv_timeout(std::time::Duration::from_secs(60))
                .expect("the chat's MCP server answers initialize");
            assert_eq!(init["id"], 1);
            writeln!(
                stdin,
                r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
            )
            .unwrap();
            Chat {
                child,
                stdin,
                rx,
                next_id: 10,
            }
        }

        /// One tools/call; the tool's JSON payload, or its refusal text.
        fn call(
            &mut self,
            tool: &str,
            args: serde_json::Value,
        ) -> Result<serde_json::Value, String> {
            use std::io::Write;
            self.next_id += 1;
            let id = self.next_id;
            let frame = serde_json::json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                "params":{"name":tool,"arguments":args}});
            writeln!(self.stdin, "{frame}").map_err(|e| e.to_string())?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
            loop {
                let v = self
                    .rx
                    .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                    .map_err(|_| format!("{tool}: no answer within 300 s"))?;
                if v["id"] != id {
                    continue;
                }
                if let Some(err) = v.get("error") {
                    return Err(err.to_string());
                }
                let text = v["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let value = serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text));
                if v["result"]["isError"] == true {
                    return Err(value.to_string());
                }
                return Ok(value);
            }
        }
    }

    /// A loopback stand-in for Hyperliquid's info endpoint: answers each request
    /// `type` from `answers` (null otherwise) and records what was asked.
    type Shared<T> = std::sync::Arc<std::sync::Mutex<T>>;

    /// The answers stay editable (`answers`), as Core's state moves.
    async fn hyperliquid_info_mock(
        answers: serde_json::Value,
    ) -> (String, Shared<Vec<String>>, Shared<serde_json::Value>) {
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = asked.clone();
        let answers = std::sync::Arc::new(std::sync::Mutex::new(answers));
        let held = answers.clone();
        let app = axum::Router::new().route(
            "/info",
            axum::routing::post(move |axum::Json(req): axum::Json<serde_json::Value>| {
                let answers = held.clone();
                let seen = seen.clone();
                async move {
                    let ty = req["type"].as_str().unwrap_or_default().to_string();
                    seen.lock().unwrap().push(ty.clone());
                    let answer = answers.lock().unwrap().get(&ty).cloned();
                    axum::Json(answer.unwrap_or(serde_json::Value::Null))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/info", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, asked, answers)
    }

    fn sim_receipt_id(sim: &serde_json::Value) -> Option<String> {
        sim["sim_receipt"]["id"]
            .as_str()
            .or_else(|| sim["sim_receipt"].as_str())
            .or_else(|| sim["sim_receipt_id"].as_str())
            .map(str::to_string)
    }

    async fn sign_text(text: &str) -> String {
        let key: alloy::signers::local::PrivateKeySigner = OWNER_KEY.parse().unwrap();
        let sig = alloy::signers::Signer::sign_message(&key, text.as_bytes())
            .await
            .unwrap();
        format!("0x{}", alloy::hex::encode(sig.as_bytes()))
    }

    fn listing(dir: &Path) -> Vec<String> {
        let mut out = vec![];
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(root, &p, out);
                } else {
                    out.push(p.strip_prefix(root).unwrap().display().to_string());
                }
            }
        }
        walk(dir, dir, &mut out);
        out.sort();
        out
    }

    /// The per-run acceptance curator (`scripts/acceptance-fixtures.sh` minted it
    /// into `ORBIT_E2E_ACCEPTANCE_DIR`, for `ORBIT_E2E_ACCEPTANCE_PORT`), serving
    /// `catalogs/<catalog>.json`; and the pin for the scratch config. Perps (a
    /// feedless paid package) install only on an `acceptance-fixtures` build.
    fn acceptance_curator(catalog: &str) -> (Curator, String) {
        use std::io::BufRead;
        let dir = PathBuf::from(std::env::var("ORBIT_E2E_ACCEPTANCE_DIR").expect(
            "ORBIT_E2E_ACCEPTANCE_DIR: run scripts/acceptance-fixtures.sh <dir> <port> first",
        ));
        let port = std::env::var("ORBIT_E2E_ACCEPTANCE_PORT").unwrap_or_else(|_| "18481".into());
        let mut child = std::process::Command::new("python3")
            .arg(format!(
                "{}/tests/fixtures/curator/serve.py",
                env!("CARGO_MANIFEST_DIR")
            ))
            .arg("--root")
            .arg(dir.join("curator"))
            .args(["--port", &port, "--state", "current", "--catalog", catalog])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("python3 runs the acceptance curator");
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let url = line.split_whitespace().last().unwrap().to_string();
        let pin: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("curator/test-curator.json")).unwrap(),
        )
        .unwrap();
        (
            Curator { child, url },
            pin["address"].as_str().unwrap().to_string(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    mod owner_safe {
        alloy::sol! {
            #[sol(rpc)]
            interface IOwnerSafe {
                    function nonce() external view returns (uint256);
                    function getTransactionHash(address to, uint256 value, bytes data, uint8 operation,
                        uint256 safeTxGas, uint256 baseGas, uint256 gasPrice, address gasToken,
                        address refundReceiver, uint256 _nonce) external view returns (bytes32);
                    function execTransaction(address to, uint256 value, bytes data, uint8 operation,
                        uint256 safeTxGas, uint256 baseGas, uint256 gasPrice, address gasToken,
                        address refundReceiver, bytes signatures) external payable returns (bool);
            }
        }
    }
    use owner_safe::IOwnerSafe;

    /// The owner approves a one-call batch Orbit prepared: their wallet signs
    /// the exact Safe transaction hash Orbit showed (checked against the
    /// Safe's own), and sends it, as the Safe app would.
    async fn owner_executes(
        w: &Walk,
        chain: &str,
        safe: Address,
        batch: &serde_json::Value,
    ) -> Result<(), String> {
        let txs: serde_json::Value = serde_json::from_str(
            batch["tx_builder_json"]
                .as_str()
                .ok_or(format!("no tx_builder_json: {batch}"))?,
        )
        .map_err(|e| e.to_string())?;
        let txs = txs["transactions"].as_array().cloned().unwrap_or_default();
        let [tx] = txs.as_slice() else {
            return Err(format!("expected one call, got {}", txs.len()));
        };
        let to: Address = tx["to"]
            .as_str()
            .unwrap_or_default()
            .parse()
            .map_err(|e| format!("{e}"))?;
        let data = alloy::hex::decode(tx["data"].as_str().unwrap_or("0x").trim_start_matches("0x"))
            .map_err(|e| e.to_string())?;
        let value = u(&tx["value"]);
        let owner_key: alloy::signers::local::PrivateKeySigner = OWNER_KEY.parse().unwrap();
        let provider = ProviderBuilder::new()
            .wallet(alloy::network::EthereumWallet::from(owner_key.clone()))
            .connect_http(w.net(chain).url.parse().unwrap());
        let s = IOwnerSafe::new(safe, &provider);
        let nonce = s.nonce().call().await.map_err(|e| e.to_string())?;
        let hash = s
            .getTransactionHash(
                to,
                value,
                data.clone().into(),
                0,
                U256::ZERO,
                U256::ZERO,
                U256::ZERO,
                Address::ZERO,
                Address::ZERO,
                nonce,
            )
            .call()
            .await
            .map_err(|e| e.to_string())?;
        let shown = batch["safe_tx_hash"].as_str().unwrap_or_default();
        if !format!("{hash:#x}").eq_ignore_ascii_case(shown) {
            return Err(format!(
                "the Safe's hash {hash:#x} is not the one shown {shown}"
            ));
        }
        let sig = alloy::signers::SignerSync::sign_hash_sync(&owner_key, &hash)
            .map_err(|e| e.to_string())?;
        let receipt = s
            .execTransaction(
                to,
                value,
                data.into(),
                0,
                U256::ZERO,
                U256::ZERO,
                U256::ZERO,
                Address::ZERO,
                Address::ZERO,
                sig.as_bytes().to_vec().into(),
            )
            .send()
            .await
            .map_err(|e| e.to_string())?
            .get_receipt()
            .await
            .map_err(|e| e.to_string())?;
        if receipt.status() {
            Ok(())
        } else {
            Err("execTransaction reverted".into())
        }
    }

    /// What is installed on `machine`: (package id, version).
    fn installed(w: &Walk, machine: &str) -> Vec<(String, String)> {
        let settings = Settings::load_from(&w.cfg).unwrap();
        orbit_mcp::packages::registry::PackageRegistry::new(settings.registry_dir())
            .list(machine)
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.package_id, p.version))
            .collect()
    }

    /// Practice sends (developer mode, `target: fork`) on or off. Owner batches
    /// are simulated for the live chain, which a `[dev_rpc_urls]` entry refuses,
    /// so it is on only around the walk's sends.
    fn developer_mode(w: &Walk, on: bool) {
        let text = std::fs::read_to_string(&w.cfg).unwrap();
        let text = match text.split_once("\n[dev_rpc_urls]\n") {
            Some((head, _)) => head.replacen("[mcp]\ndev_mode = true\n", "[mcp]\n", 1),
            None => text,
        };
        let text = if on {
            let dev_urls = w
                .nets
                .iter()
                .map(|(c, n)| format!("{c} = \"{}\"", n.url))
                .collect::<Vec<_>>()
                .join("\n");
            format!(
                "{}\n[dev_rpc_urls]\n{dev_urls}\n",
                text.replacen("[mcp]\n", "[mcp]\ndev_mode = true\n", 1)
            )
        } else {
            text
        };
        std::fs::write(&w.cfg, text).unwrap();
    }

    /// The fixture curator's billing picture names this Safe, paid.
    async fn bind_fixture_safe(c: &Curator, safe: Address) -> bool {
        reqwest::Client::new()
            .post(format!("{}/__fixture/state", c.url))
            .json(&serde_json::json!({"safe": format!("{safe:?}"), "state": "current"}))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false)
    }

    /// Hyperliquid's market list as the info endpoint shapes it, for the three
    /// markets the perps package binds (asset 0 BTC, 1 ETH, 159 HYPE).
    fn perp_meta() -> serde_json::Value {
        let mut universe = vec![];
        let mut ctxs = vec![];
        for i in 0..160u32 {
            let (name, sz, px) = match i {
                0 => ("BTC", 5, "95000.0"),
                1 => ("ETH", 4, "3500.0"),
                159 => ("HYPE", 2, "40.0"),
                _ => ("OTHER", 2, "1.0"),
            };
            let name = if name == "OTHER" {
                format!("X{i}")
            } else {
                name.to_string()
            };
            universe.push(
                serde_json::json!({"name": name, "szDecimals": sz, "maxLeverage": 20,
                "marginTableId": 20}),
            );
            ctxs.push(
                serde_json::json!({"funding": "0.0000125", "openInterest": "1000.0",
                "prevDayPx": px, "dayNtlVlm": "1000000.0", "premium": "0.0", "oraclePx": px,
                "markPx": px, "midPx": px, "impactPxs": [px, px], "dayBaseVlm": "10.0"}),
            );
        }
        // As Hyperliquid's `meta` answers: the dex's margin token is named by its spot index
        // (0 is USDC). Orbit refuses a market list without it.
        serde_json::json!([{"universe": universe, "collateralToken": 0}, ctxs])
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "spawns anvil forks of Base and HyperEVM, the acceptance curator and a chat server — 0.1.8 beta acceptance"]
    async fn beta_first_time_setup_walk() {
        let mut steps = Steps::default();
        const STARTER: &str = "dialectic/starter-kit";
        const BASIC: &str = "dialectic/basic-ops-subscribe";
        const TRANSFERS: &str = "dialectic/erc20-transfers";
        const PERPS: &str = "dialectic/hyperliquid-perps";

        // ── 1. empty HOME and config ─────────────────────────────────────────
        let t = std::time::Instant::now();
        let mut w = start_on(&["base", "hyperevm"], Some(acceptance_curator("default"))).await;
        let home = w.state.join("home");
        std::fs::create_dir_all(home.join(".config/orbit")).unwrap();
        std::os::unix::fs::symlink(&w.cfg, home.join(".config/orbit/config.toml")).unwrap();
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        }
        let before = listing(&home);
        let status0 = w.status("base").await;
        steps.record(
            "empty_home_and_config",
            Mark::Required,
            t,
            before == vec![".config/orbit/config.toml".to_string()] && w.machine("base").is_none(),
            format!(
                "HOME holds only the config link: {before:?}; next={}",
                status0["next"]
            ),
        );

        // ── 2. a Base Safe ───────────────────────────────────────────────────
        let t = std::time::Instant::now();
        give_owner_usdc(&w.net("base").reader).await;
        let base_reader = w.net("base").reader.clone();
        // The owner's one gas send to the agent, credited on the fork.
        let _: serde_json::Value = base_reader
            .raw_request(
                "anvil_setBalance".into(),
                (
                    w.operator,
                    format!("{:#x}", U256::from(10u64).pow(U256::from(18u64))),
                ),
            )
            .await
            .expect("operator gas");
        w.call(
            "record_quick_setup_inputs",
            serde_json::json!({"chain": "base", "signers": [OWNER], "threshold": 1, "tier": "free",
                "module_cooldown_seconds": MODULE_WAIT_S}),
        )
        .await
        .expect("inputs");
        let run = w
            .call(
                "run_quick_setup",
                serde_json::json!({"owner_started": true, "chain": "base", "rpc": w.net("base").url}),
            )
            .await;
        let base = w.machine("base");
        steps.record(
            "base_safe_created",
            Mark::Required,
            t,
            base.is_some(),
            format!(
                "{base:?} next={:?}",
                run.as_ref().map(|r| r["next"].clone())
            ),
        );
        let Some((machine, safe)) = base else {
            steps.print();
            panic!("no Base Safe: {:?}", steps.failed());
        };
        w.owner_send(
            "base",
            alloy::rpc::types::TransactionRequest::default()
                .from(OWNER.parse().unwrap())
                .to(USDC.parse().unwrap())
                .input(
                    alloy::sol_types::SolCall::abi_encode(&IErc20::transferCall {
                        to: safe,
                        amount: U256::from(DOLLARS),
                    })
                    .into(),
                ),
        )
        .await;

        // ── 3. packages ──────────────────────────────────────────────────────
        // The fixture curator serves the published Dialectic packages; it has no
        // orbit-* layer packages, so the walk adds the published ones.
        let t = std::time::Instant::now();
        let mut install_errors = vec![];
        for p in [STARTER, BASIC] {
            if let Err(e) = w
                .call(
                    "install_package",
                    serde_json::json!({"safe": machine, "package_id": p}),
                )
                .await
            {
                install_errors.push(format!("{p}: {e}"));
            }
        }
        steps.record(
            "packages_added",
            Mark::Required,
            t,
            install_errors.is_empty(),
            format!("errors {install_errors:?}"),
        );

        // ── 4. agent rules, signed by the owner ──────────────────────────────
        let t = std::time::Instant::now();
        let rules = async {
            let proposed = w
                .call(
                    "propose_global_mandate",
                    serde_json::json!({"profile": {
                        "intent": "yield", "allow_debt": false, "assets": ["USDC", "WETH"],
                        "intended_deposit": "100", "risk": "balanced",
                    }}),
                )
                .await?;
            let shown = w
                .call(
                    "present_mandate_for_signing",
                    serde_json::json!({"proposal_id": proposed["proposal_id"]}),
                )
                .await?;
            let sig = sign_text(shown["message_to_sign"].as_str().unwrap_or_default()).await;
            w.call(
                "submit_mandate_signature",
                serde_json::json!({"presentation_id": shown["presentation_id"], "signature": sig}),
            )
            .await
        }
        .await;
        steps.record(
            "agent_rules_signed",
            Mark::Required,
            t,
            rules.is_ok(),
            format!(
                "{:?}",
                rules
                    .as_ref()
                    .map(|r| r.to_string().chars().take(200).collect::<String>())
            ),
        );

        // ── 5. the setup batch, plan approved, one owner signature ───────────
        let t = std::time::Instant::now();
        let setup = async {
            w.call(
                "select_setup_packages",
                serde_json::json!({"chain": "base", "package_ids": [STARTER, BASIC], "safe": machine,
                    "expected_safe": safe.to_checksum(None), "expected_chain_id": 8453u64}),
            )
            .await?;
            w.call("compose_root", serde_json::json!({"safe": machine}))
                .await?;
            w.call(
                "generate_onboarding_batch",
                serde_json::json!({"safe": machine}),
            )
            .await?;
            if let Ok(asked) = w
                .call("present_funding_plan_for_signing", serde_json::json!({}))
                .await
            {
                let sig = sign_text(asked["message_to_sign"].as_str().unwrap_or_default()).await;
                let _ = w
                    .call(
                        "submit_funding_plan_signature",
                        serde_json::json!({"confirm": asked["confirm"], "signature": sig}),
                    )
                    .await;
            }
            let executed = w.sign_and_execute(&machine).await?;
            let _ = w
                .call(
                    "run_quick_setup",
                    serde_json::json!({"owner_started": true, "chain": "base", "rpc": w.net("base").url, "safe": machine}),
                )
                .await;
            Ok::<_, String>(executed)
        }
        .await;
        steps.record(
            "setup_batch_signed_and_applied",
            Mark::Required,
            t,
            setup.as_ref().is_ok_and(|e| e["stage"] == "executed"),
            format!("{:?}", setup.as_ref().map(|e| e["stage"].clone())),
        );

        // ── 6. a small swap, from a chat ─────────────────────────────────────
        // A send's facts are cross-checked against Orbit's own connections to
        // the real network, which a fork has left behind: from here the walk's
        // sends run as practice sends (developer mode, `target: fork`) on the
        // same fork.
        let t = std::time::Instant::now();
        developer_mode(&w, true);
        let swap = {
            let mut chat = Chat::open(&w, &home);
            (|| {
                let q = chat.call(
                    "get_swap_quote",
                    serde_json::json!({"safe": machine, "input_token": USDC,
                        "output_token": WETH_BASE, "input_amount_raw": "5000000"}),
                )?;
                let call = serde_json::json!({"kind": "swap", "quote_id": q["quote_id"]});
                let sim = chat.call(
                    "simulate_action",
                    serde_json::json!({"safe": machine, "call": call, "target": "fork"}),
                )?;
                let receipt = sim_receipt_id(&sim).ok_or(format!("no sim receipt: {sim}"))?;
                chat.call(
                    "execute_action",
                    serde_json::json!({"safe": machine, "call": call, "sim_receipt": receipt,
                        "idempotency_key": "beta-walk-first-swap", "target": "fork"}),
                )
            })()
        };
        let weth = IErc20::new(WETH_BASE.parse().unwrap(), &base_reader)
            .balanceOf(safe)
            .call()
            .await
            .unwrap_or_default();
        steps.record(
            "small_swap",
            Mark::Required,
            t,
            swap.is_ok() && !weth.is_zero(),
            format!(
                "Safe WETH after: {weth}; {:?}",
                swap.as_ref()
                    .map(|s| s.to_string().chars().take(300).collect::<String>())
            ),
        );

        developer_mode(&w, false);

        // ── 7. remove one package (added after setup, then taken off) ────────
        let t = std::time::Instant::now();
        let added = w
            .call(
                "install_package",
                serde_json::json!({"safe": machine, "package_id": TRANSFERS}),
            )
            .await;
        let had = installed(&w, &machine)
            .iter()
            .any(|(id, _)| id == TRANSFERS);
        let removed = w
            .call(
                "remove_package",
                serde_json::json!({"safe": machine, "package_id": TRANSFERS}),
            )
            .await;
        let left = format!("{:?}", installed(&w, &machine));
        steps.record(
            "one_package_removed",
            Mark::Required,
            t,
            added.is_ok() && had && removed.is_ok() && !left.contains(TRANSFERS),
            format!(
                "added={:?} listed={had} removed={:?} still listed={}; list: {}",
                added.as_ref().err(),
                removed.as_ref().err(),
                left.contains(TRANSFERS),
                left.chars().take(400).collect::<String>()
            ),
        );

        // ── 8. the plan paid for (Pro, which perps need) ─────────────────────
        // The fixture curator stands in for the curator's billing: the Safe is
        // marked paid ("current") and the test entitlement key is stored the way
        // `register-api-key` stores it. The plans, prices and the billing state
        // are Orbit's real reads.
        let t = std::time::Instant::now();
        let plans = w
            .call("get_plans", serde_json::json!({"safe": machine}))
            .await;
        let marked = bind_fixture_safe(&w._curator, safe).await;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let loaded = Settings::load_from(&w.cfg).unwrap();
        let stored = orbit_mcp::credentials::CredentialStore::new(loaded.credentials_dir())
            .store(
                "dialectic",
                "local-entitlement-test-only",
                &w._curator.url,
                now,
                Some(safe),
            )
            .is_ok();
        let billing = w
            .call("get_billing_status", serde_json::json!({"safe": machine}))
            .await;
        let pro = billing
            .as_ref()
            .is_ok_and(|b| b.to_string().contains("\"paid_rank\":2"));
        steps.record(
            "plan_paid",
            Mark::Required,
            t,
            plans.is_ok() && marked && stored && pro,
            format!(
                "plans={:?}; billing pro={pro}",
                plans
                    .as_ref()
                    .map(|p| p["current"].to_string())
                    .map_err(|e| e.chars().take(200).collect::<String>())
            ),
        );

        // ── 9. HyperEVM, with perps ──────────────────────────────────────────
        // Hyperliquid Core, from here on: a loopback stand-in (never the live
        // API). Every process this walk starts reads it.
        let (info_url, asked, core) = hyperliquid_info_mock(serde_json::json!({
            "userRole": {"role": "user"},
            "clearinghouseState": {"marginSummary": {"accountValue": "10.0", "totalNtlPos": "0.0",
                "totalRawUsd": "10.0", "totalMarginUsed": "0.0"},
                "crossMarginSummary": {"accountValue": "10.0", "totalNtlPos": "0.0",
                "totalRawUsd": "10.0", "totalMarginUsed": "0.0"},
                "crossMaintenanceMarginUsed": "0.0", "withdrawable": "10.0",
                "assetPositions": [], "time": 0},
            "spotClearinghouseState": {"balances": [{"coin": "USDC", "token": 0,
                "total": "10.0", "hold": "0.0", "entryNtl": "0.0"}]},
            "extraAgents": [],
            "openOrders": [],
            "frontendOpenOrders": [],
            "metaAndAssetCtxs": perp_meta(),
            "meta": perp_meta()[0].clone(),
            "perpDexs": [null],
            "spotMeta": {"universe": [], "tokens": [{"name": "USDC", "index": 0, "szDecimals": 8,
                "weiDecimals": 8, "tokenId": "0x6d1e7cde53ba9467b783cb7c530ce054",
                "isCanonical": true, "evmContract": {"address": "0x6b9e773128f453f5c2c60935ee2de2cbc5390a24",
                "evm_extra_wei_decimals": -2}, "fullName": null}]},
            "allMids": {"BTC": "95000.0", "ETH": "3500.0", "HYPE": "40.0"},
        }))
        .await;
        unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &info_url) };

        let t = std::time::Instant::now();
        let hyper_reader = w.net("hyperevm").reader.clone();
        // The agent's HyperEVM gas (three_networks covers the live Relay route).
        let _: serde_json::Value = hyper_reader
            .raw_request(
                "anvil_setBalance".into(),
                (
                    w.operator,
                    format!("{:#x}", U256::from(10u64).pow(U256::from(18u64))),
                ),
            )
            .await
            .expect("operator HyperEVM gas");
        let add_args = |revision: serde_json::Value| {
            serde_json::json!({"chain": "hyperevm", "expected_chain_id": 999u64,
                "source_safe": machine, "expected_source_safe": safe.to_checksum(None),
                "expected_source_chain_id": 8453u64, "context_revision": revision})
        };
        let revision = w
            .call(
                "get_add_chain_context",
                serde_json::json!({"source_safe": machine, "chain": "hyperevm"}),
            )
            .await
            .map(|c| c["revision"].clone())
            .unwrap_or_default();
        let mut inputs = add_args(revision);
        inputs["signers"] = serde_json::json!([OWNER]);
        inputs["threshold"] = serde_json::json!(1);
        inputs["module_cooldown_seconds"] = serde_json::json!(MODULE_WAIT_S);
        inputs["setup_plan"] = serde_json::json!({"package_ids": [STARTER, PERPS]});
        let recorded = w.call("record_quick_setup_inputs", inputs).await;
        let revision = w
            .call(
                "get_add_chain_context",
                serde_json::json!({"source_safe": machine, "chain": "hyperevm"}),
            )
            .await
            .map(|c| c["revision"].clone())
            .unwrap_or_default();
        let mut runs = vec![];
        for _ in 0..4 {
            let mut a = add_args(revision.clone());
            a["rpc"] = serde_json::json!(w.net("hyperevm").url);
            let r = w.call("run_quick_setup", a).await;
            runs.push(
                r.as_ref()
                    .map(|v| {
                        serde_json::json!({"next": v["next"],
                            "composed_error": v["corridor"]["composed"]["error"]})
                    })
                    .unwrap_or_else(|e| serde_json::json!(e)),
            );
            if w.machine("hyperevm").is_some() {
                break;
            }
        }
        let hyper = w.machine("hyperevm");
        let mut hyper_executed = Err("no HyperEVM Safe".to_string());
        let mut rules_extended = Err("no HyperEVM Safe".to_string());
        if let Some((hm, hsafe)) = &hyper {
            // The signed agent rules cover every Safe: the owner signs them again,
            // once, with HyperEVM in.
            rules_extended = async {
                let proposed = w
                    .call(
                        "propose_global_mandate",
                        serde_json::json!({"profile": {
                            "intent": "yield", "allow_debt": false, "assets": ["USDC", "WETH"],
                            "intended_deposit": "100", "risk": "balanced",
                        }}),
                    )
                    .await?;
                let shown = w
                    .call(
                        "present_mandate_for_signing",
                        serde_json::json!({"proposal_id": proposed["proposal_id"]}),
                    )
                    .await?;
                let sig = sign_text(shown["message_to_sign"].as_str().unwrap_or_default()).await;
                w.call(
                    "submit_mandate_signature",
                    serde_json::json!({"presentation_id": shown["presentation_id"], "signature": sig}),
                )
                .await
            }
            .await;
            let mut errs = vec![];
            for p in [STARTER, PERPS] {
                if let Err(e) = w
                    .call(
                        "install_package",
                        serde_json::json!({"safe": hm, "package_id": p}),
                    )
                    .await
                {
                    errs.push(format!("install {p}: {e}"));
                }
            }
            let r = async {
                // The owner's market list: BTC, found the way an agent finds it,
                // with the default signer choice (Orbit's signer kept, so stop-loss
                // and take-profit are available).
                let perms = w
                    .call("get_perp_permissions", serde_json::json!({"safe": hm}))
                    .await?;
                let found = w
                    .call(
                        "search_perp_markets",
                        serde_json::json!({"safe": hm, "dex": "", "query": "BTC"}),
                    )
                    .await?;
                let btc = found["markets"]
                    .as_array()
                    .or_else(|| found["results"].as_array())
                    .and_then(|rows| rows.iter().find(|r| r.to_string().contains("\"BTC\"")))
                    .and_then(|r| r.get("market").or(r.get("identity")).cloned())
                    .ok_or(format!("no BTC row: {found}"))?;
                let btc = btc.get("market").cloned().unwrap_or(btc);
                let saved = w
                    .call(
                        "save_perp_markets",
                        serde_json::json!({"safe": hm,
                        "baseline_root": perms["active"]["root"],
                        "markets": [btc]}),
                    )
                    .await
                    .map_err(|e| format!("save_perp_markets (perms {perms}): {e}"))?;
                let market_revision = saved["revision"].clone();
                let revision = w
                    .call(
                        "get_add_chain_context",
                        serde_json::json!({"source_safe": machine, "chain": "hyperevm"}),
                    )
                    .await
                    .map(|c| c["revision"].clone())
                    .unwrap_or_default();
                w.call(
                    "select_setup_packages",
                    serde_json::json!({"chain": "hyperevm", "package_ids": [STARTER, PERPS],
                        "safe": hm, "expected_safe": hsafe.to_checksum(None),
                        "expected_chain_id": 999u64, "source_safe": machine,
                        "expected_source_safe": safe.to_checksum(None),
                        "expected_source_chain_id": 8453u64, "context_revision": revision}),
                )
                .await?;
                w.call(
                    "compose_root",
                    serde_json::json!({"safe": hm, "perp_market_revision": market_revision}),
                )
                .await?;
                w.call("generate_onboarding_batch", serde_json::json!({"safe": hm}))
                    .await?;
                w.sign_and_execute(hm).await
            }
            .await;
            hyper_executed = match r {
                Ok(v) if errs.is_empty() => Ok(v),
                Ok(v) => Err(format!("{errs:?} then {}", v["stage"])),
                Err(e) => Err(format!("{errs:?} {e}")),
            };
            // The agent follows the status: activate the executed setup.
            let revision = w
                .call(
                    "get_add_chain_context",
                    serde_json::json!({"source_safe": machine, "chain": "hyperevm"}),
                )
                .await
                .map(|c| c["revision"].clone())
                .unwrap_or_default();
            let mut a = add_args(revision);
            a["rpc"] = serde_json::json!(w.net("hyperevm").url);
            a["safe"] = serde_json::json!(hm);
            let activated = w.call("run_quick_setup", a).await;
            println!(
                "  hyperevm activation run: {:?}",
                activated.as_ref().map(|v| v["next"].clone())
            );
            let _ = w
                .call("verify_setup", serde_json::json!({"safe": hm}))
                .await;
        }
        let hyper_status = w.status("hyperevm").await;
        let hyper_cfg = Settings::load_from(&w.cfg).ok().and_then(|st| {
            st.machines
                .get("hyperevm-safe")
                .map(|m| format!("{:?}", m.rootfile))
        });
        println!(
            "  hyperevm after setup: next={} rootfile={hyper_cfg:?}",
            hyper_status["next"]
        );
        steps.record(
            "hyperevm_added_with_perps",
            Mark::Required,
            t,
            recorded.is_ok()
                && hyper_executed
                    .as_ref()
                    .is_ok_and(|e| e["stage"] == "executed"),
            format!(
                "batch={:?} safe={hyper:?} rules re-signed={:?} runs={runs:?}",
                hyper_executed.as_ref().map(|e| e["stage"].clone()),
                rules_extended.as_ref().map(|r| r["activated"].clone()),
            ),
        );

        // ── 10. one package updated (the curator publishes perps 0.1.6) ──────
        // The same curator, same key and port, now serving the catalog whose
        // hyperliquid-perps latest is 0.1.6.
        let t = std::time::Instant::now();
        let _ = w._curator.child.kill();
        let _ = w._curator.child.wait();
        w._curator = acceptance_curator("hl016-market").0;
        bind_fixture_safe(&w._curator, safe).await;
        let updated = match &hyper {
            Some((hm, _)) => {
                w.call(
                    "install_package",
                    serde_json::json!({"safe": hm, "package_id": PERPS}),
                )
                .await
            }
            None => Err("no HyperEVM Safe".into()),
        };
        let listed = match &hyper {
            Some((hm, _)) => format!("{:?}", installed(&w, hm)),
            None => String::new(),
        };
        steps.record(
            "one_package_updated",
            Mark::Required,
            t,
            updated.is_ok() && listed.contains("0.1.6"),
            format!("installed: {listed}; {:?}", updated.as_ref().err()),
        );
        let _ = w._curator.child.kill();
        let _ = w._curator.child.wait();
        w._curator = acceptance_curator("default").0;
        bind_fixture_safe(&w._curator, safe).await;

        // ── 11. bridge Base → HyperEVM (CCTP), from a chat ───────────────────
        let t = std::time::Instant::now();
        developer_mode(&w, true);
        let bridge = {
            let mut chat = Chat::open(&w, &home);
            (|| {
                let call = serde_json::json!({"kind": "bridge", "order": {"bridge_id": 3,
                    "dest_chain": "hyperevm", "input_token": "USDC", "output_token": "USDC",
                    "amount": "10", "min_output": "10"}});
                let sim = chat.call(
                    "simulate_action",
                    serde_json::json!({"safe": machine, "call": call, "target": "fork"}),
                )?;
                let receipt = sim_receipt_id(&sim).ok_or(format!("no sim receipt: {sim}"))?;
                chat.call(
                    "execute_action",
                    serde_json::json!({"safe": machine, "call": call, "sim_receipt": receipt,
                        "idempotency_key": "beta-walk-bridge", "target": "fork"}),
                )
            })()
        };
        steps.record(
            "bridge_sent_base_to_hyperevm",
            Mark::Required,
            t,
            bridge.is_ok(),
            format!(
                "{:?}",
                bridge
                    .as_ref()
                    .map(|b| b.to_string().chars().take(300).collect::<String>())
            ),
        );

        developer_mode(&w, false);

        // ── 12. a separate fresh one-shot process claims it ──────────────────
        // Until it lands only a long-running process claims. On a fork the claim
        // also needs Circle's attestation of a burn Circle never saw, and Orbit
        // has no loopback stand-in for that service, so this stays
        // expected-to-fail.
        let t = std::time::Instant::now();
        let ops = w
            .call(
                "refresh_bridge_operation",
                serde_json::json!({"safe": machine}),
            )
            .await
            .or(w
                .call("list_incomplete_operations", serde_json::json!({}))
                .await);
        let claimed = ops
            .as_ref()
            .is_ok_and(|o| o.to_string().contains("claimed"));
        steps.record(
            "bridge_claimed_by_fresh_one_shot",
            Mark::ExpectedFail("a fresh one-shot does not claim the bridge yet"),
            t,
            bridge.is_ok() && claimed,
            format!(
                "{:?}",
                ops.as_ref()
                    .map(|c| c.to_string().chars().take(300).collect::<String>())
            ),
        );

        // ── 13. the Hyperliquid signer: the small extra batch after the first
        //        deposit ──────────────────────────────────────────────────────
        // Hyperliquid Core is the loopback stand-in started at step 9: after
        // the first deposit the Safe's Core account exists and holds USDC.
        let t = std::time::Instant::now();
        let signer = match &hyper {
            Some((hm, hsafe)) => {
                async {
                    let ident = serde_json::json!({"safe": hm, "expected_safe": hsafe.to_checksum(None),
                        "expected_chain_id": 999u64});
                    let before = w
                        .call("get_hyperliquid_signer_status", ident.clone())
                        .await?;
                    println!("  signer status after the deposit: {before}");
                    // The status names the next step: one small owner approval
                    // for Orbit's signer.
                    let mut args = ident.clone();
                    args["wallets"] = serde_json::json!([w.operator]);
                    let prepared = w.call("prepare_hyperliquid_signer", args).await?;
                    let executed = owner_executes(&w, "hyperevm", *hsafe, &prepared["batch"]).await;
                    if executed.is_ok() {
                        // Core now lists the wallet the owner approved: Orbit's separate
                        // Hyperliquid key, never the operator wallet (since 0.1.16).
                        let key = prepared["batch"]["signers"][0]["address"]
                            .as_str()
                            .and_then(|a| a.parse::<Address>().ok())
                            .ok_or(format!("the batch names no signer: {}", prepared["batch"]))?;
                        let sent = prepared["batch"]["tx_builder_json"]
                            .as_str()
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                        if key == w.operator || !sent.contains(&alloy::hex::encode(key)) {
                            return Err("the batch doesn't register Orbit's Hyperliquid key".into());
                        }
                        core.lock().unwrap()["extraAgents"] = serde_json::json!([{
                            "address": format!("{key:#x}"), "name": "dialectic-safe",
                            "validUntil": 4_102_444_800_000u64}]);
                    }
                    let status = w
                        .call(
                            "get_hyperliquid_signer_status",
                            serde_json::json!({"safe": hm, "expected_safe": hsafe.to_checksum(None),
                                "expected_chain_id": 999u64}),
                        )
                        .await;
                    Ok::<_, String>((prepared, executed.map(|_| status)))
                }
                .await
            }
            None => Err("no HyperEVM Safe".into()),
        };
        steps.record(
            "hyperliquid_signer_batch_after_first_deposit",
            Mark::Required,
            t,
            signer.as_ref().is_ok_and(|(_, e)| {
                e.as_ref()
                    .is_ok_and(|st| st.as_ref().is_ok_and(|st| st["state"] == "registered"))
            }),
            format!(
                "{:?}; Core asked: {:?}",
                signer.as_ref().map(|(p, e)| (
                    p["batch"]["items"].clone(),
                    e.as_ref().map(|st| st
                        .as_ref()
                        .map(|st| (st["state"].clone(), st["summary"].clone())))
                )),
                asked.lock().unwrap()
            ),
        );

        // ── 14. a perp order with stop-loss and take-profit, up to signed ────
        let t = std::time::Instant::now();
        developer_mode(&w, true);
        let order = match &hyper {
            Some((hm, hsafe)) => {
                let mut chat = Chat::open(&w, &home);
                let hsafe = hsafe.to_checksum(None);
                (|| {
                    let prepared = chat.call(
                        "prepare_perp_order",
                        serde_json::json!({"safe": hm, "market": "BTC", "side": "buy",
                            "size": "0.0002", "order_type": "market", "slippage_bps": 100}),
                    )?;
                    if prepared["ready"] == false {
                        return Err(format!(
                            "{prepared}; permissions: {}",
                            chat.call("get_perp_permissions", serde_json::json!({"safe": hm}))
                                .map(|p| p.to_string().chars().take(800).collect::<String>())
                                .unwrap_or_else(|e| e)
                        ));
                    }
                    let sim = chat.call(
                        "simulate_action",
                        serde_json::json!({"safe": hm, "call": prepared["call"], "target": "fork"}),
                    )?;
                    // Core fills the order (the stand-in now shows the position);
                    // stop-loss and take-profit are prepared for it up to the
                    // placement, which Orbit's registered signer signs.
                    core.lock().unwrap()["clearinghouseState"]["assetPositions"] = serde_json::json!([
                        {"type": "oneWay", "position": {"coin": "BTC", "szi": "0.0002",
                            "entryPx": "95000.0", "positionValue": "19.0", "unrealizedPnl": "0.0",
                            "leverage": {"type": "cross", "value": 20}, "marginUsed": "0.95",
                            "liquidationPx": null, "maxLeverage": 40, "returnOnEquity": "0.0",
                            "cumFunding": {"allTime": "0.0", "sinceOpen": "0.0", "sinceChange": "0.0"}}}]);
                    let protect = chat.call(
                        "protect_position",
                        serde_json::json!({"safe": hm, "expected_safe": hsafe,
                            "expected_chain_id": 999u64, "market": "BTC",
                            "stop_loss_price": "90000", "take_profit_price": "105000"}),
                    );
                    Ok((prepared, sim, protect))
                })()
            }
            None => Err("no HyperEVM Safe".into()),
        };
        steps.record(
            "perp_order_with_sl_tp_up_to_signed",
            Mark::Required,
            t,
            order.as_ref().is_ok_and(|(_, sim, protect)| {
                sim_receipt_id(sim).is_some()
                    && protect
                        .as_ref()
                        .is_ok_and(|p| p["preview_id"].is_string() || p["ready"] == true)
            }),
            format!(
                "{:?}",
                order.as_ref().map(|(p, s, pr)| (
                    p["in_words"].clone(),
                    sim_receipt_id(s),
                    pr.as_ref()
                        .map(|v| v.to_string().chars().take(300).collect::<String>())
                ))
            ),
        );
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };

        steps.print();
        let failed = steps.failed();
        assert!(
            failed.is_empty(),
            "beta first-time setup failed at: {failed:#?}"
        );
    }
}
