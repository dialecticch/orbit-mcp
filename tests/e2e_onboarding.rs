#![cfg(feature = "write")]
//! Two-chain fork onboarding e2e: empty state dir, keys, packages, one global
//! mandate, then compose (probe on) against anvil forks of mainnet and base.
//!
//! Uses the live install's topology (same Safe and module address on both
//! chains) and drives everything through `cli::call_tool`, the same JSON-RPC
//! dispatch an MCP host and the `makinax` CLI use.
//!
//! The packages are vendored published manifests (`tests/fixtures/vendored/`),
//! read as the fixture curator's re-signed copies in
//! `tests/fixtures/curator/legacy/`. `dialectic/eth-yield 0.6.1` is the
//! positive path (mainnet). `dialectic/usd-yield 0.6.1` is a deliberate
//! negative case: it declares Base while referencing a Morpho lens with no code
//! on 8453, so its Base composition must refuse.
//!
//! Before composing, the mainnet fork's module gets its three position/swap
//! loss caps zeroed via an impersonated owner call. The caps must ride the
//! generated batch, the prelude must apply on the fork before probing, and
//! composition must need no prior owner transaction.
//!
//! Run:
//!   ./scripts/stage-integrations.sh .e2e-integrations
//!   ORBIT_E2E_INTEGRATIONS_DIR=$PWD/.e2e-integrations \
//!     cargo test --test e2e_onboarding -- --ignored --nocapture
//!
//! `ORBIT_E2E_MODULE` is the module under test (the same address on both chains); the tests
//! skip without it.

use std::time::Instant;

use alloy::{
    node_bindings::{Anvil, AnvilInstance},
    primitives::{U256, keccak256},
};
use orbit_mcp::settings::Settings;

#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

/// The live install's real topology — same Safe, same module, both chains. The module comes from
/// `ORBIT_E2E_MODULE`; both tests skip without it.
const SAFE: &str = "0xe599729C2EF323B5758211ee4908CF384Eb18E44";
static MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MODULE");
/// Pin of the integrations checkout (see scripts/stage-integrations.sh).
const INTEGRATIONS_REF: &str = "43c2f4ea86060df405197f05529fe014a51ef53a";

const MAINNET_RPC: &str = "https://ethereum-rpc.publicnode.com";
const BASE_RPC: &str = "https://base-rpc.publicnode.com";

/// The vendored 0.6.1 pair, re-signed by the fixture curator's test key
/// (`tests/fixtures/curator/legacy/`, made by `scripts/resign-fixtures.sh`).
/// Only `curator.pubkey` and the signature differ from the published content.
fn fixture(name: &str) -> String {
    format!(
        "{}/tests/fixtures/curator/legacy/{name}",
        env!("CARGO_MANIFEST_DIR")
    )
}

/// The `[packages.trusted_curators]` line that pins the fixture curator's
/// TEST key in this disposable config only.
fn test_curator_pin() -> String {
    let v: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(format!(
            "{}/tests/fixtures/curator/test-curator.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap(),
    )
    .unwrap();
    format!(
        "[packages.trusted_curators]\ndialectic = \"{}\"\n",
        v["address"].as_str().unwrap()
    )
}

/// One tool call over the same in-memory JSON-RPC dispatch the CLI and an MCP
/// host use. A fresh `Service` per call; state persists in the config's paths.
async fn call(
    cfg_path: &std::path::Path,
    tool: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let settings = Settings::load_from(cfg_path).map_err(|e| e.to_string())?;
    orbit_mcp::cli::call_tool(settings, tool, args).await
}

/// The fixture curator (`tests/fixtures/curator/serve.py`) on loopback, with
/// its test credential stored for every Safe in this disposable config.
/// `ORBIT_TEST_CURATOR_URL` only works with loopback RPCs (the forks are).
struct FixtureCurator {
    child: std::process::Child,
}

impl Drop for FixtureCurator {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn fixture_curator(cfg_path: &std::path::Path) -> FixtureCurator {
    use std::io::BufRead;
    let mut child = std::process::Command::new("python3")
        .arg(format!(
            "{}/tests/fixtures/curator/serve.py",
            env!("CARGO_MANIFEST_DIR")
        ))
        .args(["--port", "0", "--safe", SAFE, "--state", "current"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("python3 runs the fixture curator");
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let url = line.split_whitespace().last().unwrap().to_string();
    assert!(url.starts_with("http://127.0.0.1:"), "{line}");
    // Env is process-global; both callers are `#[ignore]` fork tests.
    unsafe { std::env::set_var("ORBIT_TEST_CURATOR_URL", &url) };
    let settings = Settings::load_from(cfg_path).unwrap();
    let store = orbit_mcp::credentials::CredentialStore::new(settings.credentials_dir());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    for m in settings.machines.values() {
        store
            .store(
                "dialectic",
                "local-entitlement-test-only",
                &url,
                now,
                Some(m.safe),
            )
            .unwrap();
    }
    println!("fixture curator at {url}; test credential stored for each Safe");
    FixtureCurator { child }
}

/// Send one impersonated owner call on a fork (trap-arming prelude).
async fn impersonated(url: &str, from: &str, to: &str, data: Vec<u8>) {
    let client = reqwest::Client::new();
    let post = |method: &str, params: serde_json::Value| {
        client
            .post(url)
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
            .send()
    };
    post("anvil_impersonateAccount", serde_json::json!([from]))
        .await
        .unwrap();
    post(
        "anvil_setBalance",
        serde_json::json!([from, "0x8AC7230489E80000"]),
    )
    .await
    .unwrap();
    let tx = serde_json::json!([{ "from": from, "to": to,
        "data": format!("0x{}", alloy::primitives::hex::encode(&data)), "gas": "0x100000" }]);
    let body: serde_json::Value = post("eth_sendTransaction", tx)
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        body.get("error").is_none(),
        "impersonated call failed: {body}"
    );
    // Wait until it is mined: anvil answers eth_sendTransaction before the
    // block exists. A revert is fine here (disabling an already-removed module
    // reverts GS103); the reads after each step assert the state that matters.
    for _ in 0..100 {
        let rc: serde_json::Value = post(
            "eth_getTransactionReceipt",
            serde_json::json!([body["result"].clone()]),
        )
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
        if !rc["result"].is_null() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("impersonated call was not mined within 10 s: {body}");
}

/// selector(sig) ++ abi(uint256)
fn setter_calldata(sig: &str, v: u64) -> Vec<u8> {
    let mut data = keccak256(sig.as_bytes())[..4].to_vec();
    data.extend_from_slice(&U256::from(v).to_be_bytes::<32>());
    data
}

/// selector(sig) ++ abi(address, address) — Safe.disableModule(prev, module).
fn two_addr_calldata(sig: &str, a: &str, b: &str) -> Vec<u8> {
    let mut data = keccak256(sig.as_bytes())[..4].to_vec();
    for addr in [a, b] {
        let parsed: alloy::primitives::Address = addr.parse().unwrap();
        data.extend_from_slice(&[0u8; 12]);
        data.extend_from_slice(parsed.as_slice());
    }
    data
}

/// Read a single-address-arg bool getter on a fork (isModuleEnabled/isOperator).
async fn read_flag(url: &str, to: &str, sig: &str, addr: &str) -> bool {
    let mut data = keccak256(sig.as_bytes())[..4].to_vec();
    let parsed: alloy::primitives::Address = addr.parse().unwrap();
    data.extend_from_slice(&[0u8; 12]);
    data.extend_from_slice(parsed.as_slice());
    let client = reqwest::Client::new();
    let resp: serde_json::Value = client
        .post(url)
        .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"eth_call",
            "params":[{"to": to, "data": format!("0x{}", alloy::primitives::hex::encode(&data))},"latest"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    resp["result"]
        .as_str()
        .map(|h| h.trim_start_matches("0x").trim_start_matches('0') == "1")
        .unwrap_or(false)
}

/// Read a module uint getter on a fork.
async fn read_u256(url: &str, to: &str, sig: &str) -> U256 {
    let sel = &keccak256(sig.as_bytes())[..4];
    let client = reqwest::Client::new();
    let resp: serde_json::Value = client
        .post(url)
        .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"eth_call",
            "params":[{"to": to, "data": format!("0x{}", alloy::primitives::hex::encode(sel))},"latest"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let hexv = resp["result"].as_str().unwrap_or("0x0");
    U256::from_str_radix(hexv.trim_start_matches("0x"), 16).unwrap_or_default()
}

/// Compose on a live mainnet fork, accepting a refusal only when every blocked
/// position is a failed deposit into a vault whose own `maxDeposit(safe)` reads
/// 0 on the fork. Any other block still fails the test. Returns the
/// composition and the position ids the market closed.
async fn compose_allowing_market_closed_vaults(
    cfg_path: &std::path::Path,
    args: serde_json::Value,
    fork_url: &str,
) -> Result<(serde_json::Value, std::collections::BTreeSet<String>), String> {
    let first = match call(cfg_path, "compose_root", args.clone()).await {
        Ok(c) => return Ok((c, Default::default())),
        Err(e) => e,
    };
    if !first.contains("INOPERABLE on a fork") {
        return Err(first);
    }
    let start = first
        .find("[{")
        .ok_or_else(|| format!("refusal lists no positions: {first}"))?;
    let blocked: Vec<serde_json::Value> = serde_json::Deserializer::from_str(&first[start..])
        .into_iter::<Vec<serde_json::Value>>()
        .next()
        .and_then(|r| r.ok())
        .ok_or_else(|| format!("refusal's position list unreadable: {first}"))?;
    let mut closed = std::collections::BTreeSet::new();
    for b in &blocked {
        let detail = b["detail"].as_str().unwrap_or_default();
        // The vault is the failing frame's target (`failing_frame.context`); the
        // older "calling 0x…" wording is also read. A missing vault fails below.
        let vault = detail
            .split("calling 0x")
            .nth(1)
            .and_then(|r| r.get(..40))
            .map(|h| format!("0x{h}"))
            .or_else(|| {
                b["evidence"]["failing_frame"]["context"]
                    .as_str()
                    .filter(|a| a.len() == 42 && a.starts_with("0x"))
                    .map(str::to_string)
            });
        let (true, Some(vault)) = (detail.starts_with("OPEN (deposit) reverts"), vault) else {
            return Err(format!(
                "a block that is not a refused deposit: {b}\n{first}"
            ));
        };
        // maxDeposit(address) with the Safe as receiver.
        let mut data = keccak256(b"maxDeposit(address)")[..4].to_vec();
        data.extend_from_slice(&[0u8; 12]);
        data.extend_from_slice(
            SAFE.parse::<alloy::primitives::Address>()
                .unwrap()
                .as_slice(),
        );
        let resp: serde_json::Value = reqwest::Client::new()
            .post(fork_url)
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"eth_call",
                "params":[{"to": vault, "data": format!("0x{}", alloy::primitives::hex::encode(&data))},"latest"]}))
            .send()
            .await
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        let max = resp["result"]
            .as_str()
            .map(|h| U256::from_str_radix(h.trim_start_matches("0x"), 16).unwrap_or(U256::MAX))
            .unwrap_or(U256::MAX);
        if max != U256::ZERO {
            return Err(format!(
                "vault {vault} refused the deposit but its maxDeposit is {max}, not 0: {b}\n{first}"
            ));
        }
        println!(
            "market: vault {vault} is closed to deposits (maxDeposit 0); the probe's block is right"
        );
        closed.insert(b["position_id"].as_str().unwrap_or_default().to_string());
    }
    let mut args = args;
    args["accept_inoperable"] = serde_json::json!(true);
    let c = call(cfg_path, "compose_root", args).await?;
    Ok((c, closed))
}

/// The real state directory, and a snapshot of it.
///
/// `ORBIT_STATE_DIR` overrides it, so a run must leave the real one untouched.
fn real_state_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("HOME").expect("HOME")).join(".orbit")
}

/// Files under the real state dir, so "untouched" is measured.
fn real_state_fingerprint() -> Vec<String> {
    let root = real_state_dir();
    if !root.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for e in walk(&root) {
        let meta = std::fs::metadata(&e).ok();
        let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        out.push(format!("{} {}", e.display(), len));
    }
    out.sort();
    out
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

/// Point Orbit's state at `dir` for the rest of this test, and prove on the
/// way out that the real one was not touched.
///
/// Env is process-global; both callers are `#[ignore]` and run in separate
/// invocations. The closing assertion would catch a race.
struct StateIsolation {
    before: Vec<String>,
}

impl StateIsolation {
    fn begin(dir: &std::path::Path) -> Self {
        unsafe { std::env::set_var("ORBIT_STATE_DIR", dir) };
        Self {
            before: real_state_fingerprint(),
        }
    }

    fn assert_real_state_untouched(&self) {
        let after = real_state_fingerprint();
        assert_eq!(
            self.before,
            after,
            "the fork lane wrote into the developer's REAL state directory ({}). It must write \
             only under ORBIT_STATE_DIR — a test that clobbers `calibers/<machine>.json` \
             overwrites the persisted caliber compose_root trusts",
            real_state_dir().display()
        );
    }
}

#[tokio::test]
#[ignore = "fork lane: needs anvil + staged integrations (ORBIT_E2E_INTEGRATIONS_DIR)"]
async fn two_chain_onboarding_reaches_one_batch_per_chain() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    let t0 = Instant::now();
    let Some(assets) = std::env::var("ORBIT_E2E_INTEGRATIONS_DIR").ok() else {
        eprintln!(
            "SKIP-LOUDLY: ORBIT_E2E_INTEGRATIONS_DIR not set — run scripts/stage-integrations.sh"
        );
        return;
    };

    // ── two forks, the real chains ─────────────────────────────────────────
    let anvil_main: AnvilInstance = Anvil::new()
        .fork(MAINNET_RPC)
        .try_spawn()
        .expect("anvil mainnet");
    let anvil_base: AnvilInstance = Anvil::new().fork(BASE_RPC).try_spawn().expect("anvil base");
    let (main_url, base_url) = (anvil_main.endpoint(), anvil_base.endpoint());
    println!("forks: mainnet={main_url} base={base_url}");

    // ── empty state dir + config ───────────────────────────────────────────
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    // Point Orbit's state dir at the tempdir.
    let isolation = StateIsolation::begin(state);
    let catalog = serde_json::json!({
        "schema_version": "1",
        "packages": [
            serde_json::from_str::<serde_json::Value>(
                &std::fs::read_to_string(fixture("dialectic-eth-yield-0.6.1.manifest.json")).unwrap()
            ).unwrap(),
            serde_json::from_str::<serde_json::Value>(
                &std::fs::read_to_string(fixture("dialectic-usd-yield-0.6.1.manifest.json")).unwrap()
            ).unwrap(),
        ],
    });
    std::fs::write(state.join("catalog.json"), catalog.to_string()).unwrap();

    // Keys: both keystores in one local step.
    let ks_dir = state.join("keystore");
    let op = orbit_mcp::keystore_wizard::parse_role(Some("operator")).unwrap();
    let gd = orbit_mcp::keystore_wizard::parse_role(Some("guardian")).unwrap();
    let (op_path, op_addr) =
        orbit_mcp::keystore_wizard::create(&ks_dir, op, "e2e-passphrase").expect("operator ks");
    let (_gd_path, gd_addr) =
        orbit_mcp::keystore_wizard::create(&ks_dir, gd, "e2e-passphrase").expect("guardian ks");
    println!(
        "keys: operator={op_addr} guardian={gd_addr} ({})",
        op_path.display()
    );

    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
mainnet = "{main_url}"
base = "{base_url}"

[fork]
probe = "off"

[compose]
integrations_dir = "{assets}"
integrations_ref = "{INTEGRATIONS_REF}"

[packages]
catalog_url = "{cat}"
dir = "{pkgs}"
{pin}

[safes.mainnet-safe]
chain = "mainnet"
safe = "{SAFE}"
module = "{MODULE}"
operator_address = "{op_addr}"
guardian_address = "{gd_addr}"
default_context = true

[safes.base-safe]
chain = "base"
safe = "{SAFE}"
module = "{MODULE}"
operator_address = "{op_addr}"
guardian_address = "{gd_addr}"
"#,
        db = state.join("t.db").display(),
        audit = state.join("audit.jsonl").display(),
        cat = state.join("catalog.json").display(),
        pkgs = state.join("pkgs").display(),
        pin = test_curator_pin(),
    );
    let cfg_path = state.join("config.toml");
    std::fs::write(&cfg_path, toml).unwrap();

    // ── stage 1+2: chains + identity verified ──────────────────────────────
    for (chain, url) in [("mainnet", &main_url), ("base", &base_url)] {
        let root = read_u256(url, &MODULE, "allowedInstrRoot()").await;
        println!("identity[{chain}]: same Safe+module answer on-chain (root={root:#x})");
    }
    let status = call(
        &cfg_path,
        "get_onboarding_status",
        serde_json::json!({"safe":"mainnet-safe"}),
    )
    .await
    .expect("the state machine answers");
    println!(
        "stage machine at start: {}",
        status["summary"].as_str().unwrap_or("?")
    );

    // ── manufacture the fresh 0→1 state on the forks ───────────────────────
    // Root and caps are zeroed and the module is disabled on both forks, the
    // unprovisioned state of a blank Safe. The operator was never registered,
    // so isOperator is false by construction. Done via the impersonated owner,
    // not by the product.
    for url in [&main_url, &base_url] {
        impersonated(
            url,
            SAFE,
            &MODULE,
            setter_calldata("setAllowedInstrRoot(bytes32)", 0),
        )
        .await;
        // Safe module list is a linked list; with this module at the head the
        // prev pointer is the sentinel.
        impersonated(
            url,
            SAFE,
            SAFE,
            two_addr_calldata(
                "disableModule(address,address)",
                "0x0000000000000000000000000000000000000001",
                &MODULE,
            ),
        )
        .await;
    }
    for sig in [
        "setMaxPositionIncreaseLossBps(uint256)",
        "setMaxPositionDecreaseLossBps(uint256)",
        "setMaxSwapLossBps(uint256)",
    ] {
        impersonated(&main_url, SAFE, &MODULE, setter_calldata(sig, 0)).await;
    }
    assert_eq!(
        read_u256(&main_url, &MODULE, "maxSwapLossBps()").await,
        U256::ZERO,
        "trap armed: fresh-module state (0 bps) on the fork"
    );
    assert_eq!(
        read_u256(&main_url, &MODULE, "allowedInstrRoot()").await,
        U256::ZERO,
        "fresh-install state: no root on the fork"
    );
    assert!(
        !read_flag(&main_url, SAFE, "isModuleEnabled(address)", &MODULE).await,
        "UNPROVISIONED state: the module must NOT be enabled — the owner batch enables it"
    );
    assert!(
        !read_flag(
            &main_url,
            &MODULE,
            "isOperator(address)",
            &format!("{op_addr}")
        )
        .await,
        "UNPROVISIONED state: the fresh operator must not be registered yet"
    );

    // ── packages (real vendored manifests, file catalog) ───────────────────
    let _curator = fixture_curator(&cfg_path);
    for (safe, pkg) in [
        ("mainnet-safe", "dialectic/eth-yield"),
        ("base-safe", "dialectic/usd-yield"),
    ] {
        call(
            &cfg_path,
            "install_package",
            serde_json::json!({"safe": safe, "package_id": pkg, "accept_issues": true}),
        )
        .await
        .unwrap_or_else(|e| panic!("install {pkg} on {safe}: {e}"));
        println!("installed {pkg} on {safe}");
    }

    // ── ordering: compose before any mandate must refuse ───────────────────
    // Stubbing the gate would make this compose succeed and fail the expect_err.
    match call(
        &cfg_path,
        "compose_root",
        serde_json::json!({
            "safe": "mainnet-safe",
            "add_packages": [{"package_id": "dialectic/eth-yield"}],
            "include_requirements": true,
            "accept_suspect_routes": true,
        }),
    )
    .await
    {
        Err(msg) => {
            assert!(
                msg.contains("mandate_drafted"),
                "the refusal must NAME the missing stage: {msg}"
            );
            println!("ordering gate: compose-before-mandate refused, naming the stage");
        }
        Ok(_) => panic!(
            "U4 REGRESSION: compose_root succeeded with NO mandate in existence — policy must \
             precede authorization"
        ),
    }

    // ── one GLOBAL mandate from the five-question profile ──────────────────
    let proposed = call(
        &cfg_path,
        "propose_global_mandate",
        // `allow_debt` is asked directly; `intent` alone is refused rather than
        // read as a denial.
        serde_json::json!({"profile": {
            "intent": "yield",
            "allow_debt": false,
            "assets": ["WETH", "USDC"],
            "intended_deposit": "1000",
            "risk": "balanced",
        }}),
    )
    .await
    .expect("the five-question profile proposes one global document");
    assert_eq!(proposed["stage"], "proposed", "{proposed}");
    // One EIP-191 activation message = one owner signature, counted from the
    // artifact.
    let sig = proposed["message_to_sign"]
        .as_str()
        .expect("a proposal carries its activation message")
        .to_string();
    assert!(!sig.is_empty(), "one activation message to sign");
    println!(
        "mandate proposed for the fleet: per_tx={} review.above={}",
        proposed["owner_values"]["global.caps.per_tx"],
        proposed["owner_values"]["global.review.above_per_tx"]
    );

    // ── compose, POSITIVE path (mainnet, probe ON, caps ride the batch) ────
    let (cjson, market_closed) = compose_allowing_market_closed_vaults(
        &cfg_path,
        serde_json::json!({
            "safe": "mainnet-safe",
            "add_packages": [{"package_id": "dialectic/eth-yield"}],
            "include_requirements": true,
            "accept_suspect_routes": true,
        }),
        &main_url,
    )
    .await
    .unwrap_or_else(|e| panic!("POSITIVE compose (mainnet) refused: {e}"));

    // Installation (on-chain root zero): compose emits no signable artifact;
    // the root rides the single onboarding batch.
    assert_eq!(
        cjson["installation"], true,
        "a zero on-chain root must register as installation: {cjson}"
    );
    assert!(
        cjson["tx_builder_json"].is_null(),
        "installation must not emit a SECOND signable batch from compose — the root rides \
         the onboarding batch: {}",
        cjson["tx_builder_json"]
    );
    let calls: Vec<String> = cjson["calls"]
        .as_array()
        .expect("call summary present")
        .iter()
        .map(|c| c.as_str().unwrap_or_default().to_string())
        .collect();
    println!("mainnet batch: {} call(s)", calls.len());
    for c in &calls {
        println!("  {c}");
    }
    // The three caps are in the batch, before the root.
    let idx = |needle: &str| calls.iter().position(|c| c.contains(needle));
    let root_idx = idx("setAllowedInstrRoot").expect("root call present, last");
    for cap in [
        "setMaxPositionIncreaseLossBps",
        "setMaxPositionDecreaseLossBps",
        "setMaxSwapLossBps",
    ] {
        let ci = idx(cap).unwrap_or_else(|| {
            panic!(
                "THE ORDERING TRAP: `{cap}` missing from the batch — composition would depend on \
                 a prior owner tx. calls: {calls:#?}"
            )
        });
        assert!(ci < root_idx, "`{cap}` must precede the root");
    }
    // Probe verdicts: every eth-yield position operable, except a vault the
    // market has closed to deposits (maxDeposit 0). A skipped probe would say
    // `probe_disabled` and fail here.
    let ops = cjson["operability"]
        .as_array()
        .expect("operability present");
    assert!(!ops.is_empty(), "positions were probed");
    let mut operable = 0usize;
    for o in ops {
        let pid = o["position_id"].as_str().unwrap_or_default();
        if market_closed.contains(pid) {
            assert_eq!(
                o["status"], "blocked",
                "a market-closed vault must be reported blocked, not waved through: {o}"
            );
            continue;
        }
        assert_eq!(
            o["status"], "operable",
            "positive path demands operable positions: {o}"
        );
        operable += 1;
    }
    assert!(
        operable > 0,
        "every position is market-closed, so nothing proves the positive path: {ops:?}"
    );
    println!(
        "operability: {operable} position(s) operable (probe ON, isolated, retried); \
         {} closed to deposits by the market",
        market_closed.len()
    );

    // ── compose, negative case (base, usd-yield) — refuses by design ───────
    match call(
        &cfg_path,
        "compose_root",
        serde_json::json!({
            "safe": "base-safe",
            "add_packages": [{"package_id": "dialectic/usd-yield"}],
            "include_requirements": true,
            "accept_suspect_routes": true,
        }),
    )
    .await
    {
        Err(msg) => {
            println!("NEGATIVE case (base/usd-yield) refused as designed:\n  {msg}");
            assert!(!msg.trim().is_empty(), "a refusal must explain itself");
        }
        Ok(r) => panic!(
            "usd-yield on Base must REFUSE (E1: dead Morpho lens on 8453, all eight published \
             versions) — a pass here means the gate tests a catalog that does not exist: {r}"
        ),
    }

    println!(
        "MEASURED: wall-clock {:.1}s automated; mainnet composed with caps before the root, \
         base refused by design",
        t0.elapsed().as_secs_f64()
    );

    // Isolation check.
    isolation.assert_real_state_untouched();

    drop(anvil_main);
    drop(anvil_base);
}

/// The same composition 20 times against one fork must give identical roots
/// and identical operability verdict sets.
///
/// Nightly tier; gated on ORBIT_E2E_STABILITY=1 in addition to the fork-lane env.
#[tokio::test]
#[ignore = "nightly: 20-run compose stability (ORBIT_E2E_STABILITY=1 + staged integrations)"]
async fn compose_stability_twenty_runs_identical() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    if std::env::var("ORBIT_E2E_STABILITY").ok().as_deref() != Some("1") {
        eprintln!("SKIP-LOUDLY: ORBIT_E2E_STABILITY != 1");
        return;
    }
    let Some(assets) = std::env::var("ORBIT_E2E_INTEGRATIONS_DIR").ok() else {
        eprintln!("SKIP-LOUDLY: ORBIT_E2E_INTEGRATIONS_DIR not set");
        return;
    };

    let anvil_main: AnvilInstance = Anvil::new().fork(MAINNET_RPC).try_spawn().expect("anvil");
    let main_url = anvil_main.endpoint();
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let isolation = StateIsolation::begin(state);
    let catalog = serde_json::json!({
        "schema_version": "1",
        "packages": [serde_json::from_str::<serde_json::Value>(
            &std::fs::read_to_string(fixture("dialectic-eth-yield-0.6.1.manifest.json")).unwrap()
        ).unwrap()],
    });
    std::fs::write(state.join("catalog.json"), catalog.to_string()).unwrap();
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"
[rpc_urls]
mainnet = "{main_url}"
[fork]
probe = "off"
[compose]
integrations_dir = "{assets}"
integrations_ref = "{INTEGRATIONS_REF}"
[packages]
catalog_url = "{cat}"
dir = "{pkgs}"
{pin}
[safes.mainnet-safe]
chain = "mainnet"
safe = "{SAFE}"
module = "{MODULE}"
# The valuation proof (accountForPositionBatch) is operator-gated on-chain;
# the batch's addOperator applies on the fork prelude, and the reads carry
# this identity as `from`. Anvil's well-known #0 address — no key needed,
# the fork impersonates.
operator_address = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
default_context = true
"#,
        db = state.join("t.db").display(),
        audit = state.join("audit.jsonl").display(),
        cat = state.join("catalog.json").display(),
        pkgs = state.join("pkgs").display(),
        pin = test_curator_pin(),
    );
    let cfg_path = state.join("config.toml");
    std::fs::write(&cfg_path, toml).unwrap();

    // Rewind the fork to the 0→1 state: a fresh install composes against an
    // unrooted module.
    impersonated(
        &main_url,
        SAFE,
        &MODULE,
        setter_calldata("setAllowedInstrRoot(bytes32)", 0),
    )
    .await;

    let _curator = fixture_curator(&cfg_path);
    call(
        &cfg_path,
        "install_package",
        serde_json::json!({"safe": "mainnet-safe", "package_id": "dialectic/eth-yield", "accept_issues": true}),
    )
    .await
    .expect("install");
    call(
        &cfg_path,
        "propose_global_mandate",
        // `allow_debt` is asked directly.
        serde_json::json!({"profile": {"intent": "yield", "allow_debt": false,
            "assets": ["WETH"], "intended_deposit": "1000", "risk": "balanced"}}),
    )
    .await
    .expect("mandate");

    let mut seen: Option<(String, String)> = None;
    for i in 1..=20 {
        let (c, _market_closed) = compose_allowing_market_closed_vaults(
            &cfg_path,
            serde_json::json!({
                "safe": "mainnet-safe",
                "add_packages": [{"package_id": "dialectic/eth-yield"}],
                "include_requirements": true,
                "accept_suspect_routes": true,
                // keep_existing=false: every run is the same composition from scratch.
                "keep_existing": false,
            }),
            &anvil_main.endpoint(),
        )
        .await
        .unwrap_or_else(|e| panic!("run {i}/20 REFUSED — 1 flake in 20 is the pre-fix world: {e}"));
        let root = c["root_diff"]["new_root"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let mut verdicts: Vec<String> = c["operability"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|o| {
                        format!(
                            "{}:{}",
                            o["position_id"].as_str().unwrap_or("?"),
                            o["status"].as_str().unwrap_or("?")
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        verdicts.sort();
        let sig = (root.clone(), verdicts.join(","));
        match &seen {
            None => {
                println!("run 1/20: root={root} verdicts=[{}]", sig.1);
                seen = Some(sig);
            }
            Some(first) => {
                assert_eq!(
                    first, &sig,
                    "run {i}/20 DIVERGED — §5.5 demands 20 identical results"
                );
                println!("run {i}/20: identical");
            }
        }
    }
    isolation.assert_real_state_untouched();
    drop(anvil_main);
}
