#![cfg(feature = "write")]
//! Policy fork E2E: scenarios (a)–(h) against an anvil mainnet fork with the
//! live machine's real rootfile, plus the audit chain.
//!
//! Run: cargo test --test e2e_policy -- --ignored --nocapture
//! Env: ORBIT_E2E_SAFE, ORBIT_E2E_MAINNET_LEGACY_MODULE  the machine's Safe and module
//!      (required; the test skips without them)

use orbit_mcp::chain::ProvidersExt as _;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use alloy::{
    network::TransactionBuilder,
    node_bindings::Anvil,
    primitives::{Address, TxKind, U256},
    providers::Provider,
    sol_types::SolCall,
};
use orbit_mcp::{
    Error,
    chain::{
        Providers,
        module::{IERC20, IMakinaXModule},
        signer::build_wallet,
    },
    indexer::IndexerStore,
    instructions::{InstructionLibrary, builder::ParamValue},
    owner,
    pipeline::{self, ExecOutcome, PipelineCtx},
    policy::{FileStaleness, MandateRegistry, StaticSeverity},
    safety::AuditLog,
    settings::Settings,
    writes::{CallSpec, ExecTarget, ExecuteArgsCore, ForkManager, SimBackend, SimReceiptStore},
};

#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

static SAFE: E2eAccount = E2eAccount::new("ORBIT_E2E_SAFE");
static MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_LEGACY_MODULE");
const USDC: &str = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48";
/// FiatTokenV2_2 keeps balances (with the blacklist bit) at slot 9; the
/// harness sets the Safe's USDC there.
const USDC_BALANCE_SLOT: u64 = 9;
const ANVIL_KEY0: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
const ANVIL_ADDR0: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";

fn mandate_toml(
    version: u64,
    per_tx: &str,
    daily: &str,
    confirm_per_tx: &str,
    confirm_daily: &str,
) -> String {
    format!(
        r#"
[mandate]
version = {version}
machine = "uniswap-x-filler"

[caps]
per_tx = "{per_tx}"
daily_deployment = "{daily}"

[cadence]
max_actions_per_hour = 20
max_actions_per_day = 40

[review]
mode = "explicit_approval"
above_per_tx = "{confirm_per_tx}"
above_daily = "{confirm_daily}"

[scope]
allow_debt_positions = false
"#
    )
}

fn write_mandate(path: &std::path::Path, content: &str) {
    std::fs::write(path, content).unwrap();
    // force a distinct mtime so hot-reload sees the change immediately
    let t = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
    filetime::set_file_mtime(path, filetime::FileTime::from_system_time(t)).unwrap();
}

fn supply_call(amount: &str) -> CallSpec {
    CallSpec::ManagePosition {
        mgmt_action: "aavev3.add_collateral.USDC".into(),
        mgmt_params: [(
            "amount_to_deposit".to_string(),
            ParamValue::Str(amount.into()),
        )]
        .into_iter()
        .collect(),
        acct_action: None,
        acct_params: Default::default(),
    }
}

fn withdraw_call(amount: &str) -> CallSpec {
    CallSpec::ManagePosition {
        mgmt_action: "aavev3.withdraw_collateral.USDC".into(),
        mgmt_params: [(
            "amount_collateral_to_withdraw".to_string(),
            ParamValue::Str(amount.into()),
        )]
        .into_iter()
        .collect(),
        acct_action: None,
        acct_params: Default::default(),
    }
}

fn core(receipt: &str, key: &str) -> ExecuteArgsCore {
    ExecuteArgsCore {
        sim_receipt: receipt.to_string(),
        idempotency_key: key.to_string(),
        initiator: "agent".into(),
        target: ExecTarget::Dev,
    }
}

async fn impersonated_send<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    from: Address,
    to: Address,
    data: Vec<u8>,
) {
    let _: serde_json::Value = provider
        .raw_request("anvil_impersonateAccount".into(), (from,))
        .await
        .expect("impersonate");
    let _: serde_json::Value = provider
        .raw_request(
            "anvil_setBalance".into(),
            (from, U256::from(10u64).pow(U256::from(19u64))),
        )
        .await
        .expect("setBalance");
    let tx = alloy::rpc::types::TransactionRequest::default()
        .with_from(from)
        .with_kind(TxKind::Call(to))
        .with_input(data);
    let hash: alloy::primitives::B256 = provider
        .raw_request("eth_sendTransaction".into(), (tx,))
        .await
        .expect("impersonated send");
    for _ in 0..50 {
        if let Ok(Some(r)) = provider.get_transaction_receipt(hash).await {
            assert!(r.status(), "setup tx reverted");
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("no receipt for setup tx");
}

/// Set `to`'s USDC balance on the fork (harness set-up, not a transfer).
async fn give_usdc<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    usdc: Address,
    to: Address,
    amount: U256,
) {
    let slot = alloy::primitives::keccak256(
        [
            to.into_word().as_slice(),
            U256::from(USDC_BALANCE_SLOT).to_be_bytes::<32>().as_slice(),
        ]
        .concat(),
    );
    let _: serde_json::Value = provider
        .raw_request(
            "anvil_setStorageAt".into(),
            (usdc, slot, alloy::primitives::B256::from(amount)),
        )
        .await
        .expect("set USDC");
    assert_eq!(
        IERC20::new(usdc, provider)
            .balanceOf(to)
            .call()
            .await
            .unwrap(),
        amount
    );
}

/// The scenarios' future is deep in a debug build: run it on a thread with
/// room, so the test doesn't need RUST_MIN_STACK to pass.
#[test]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
fn e2e_policy_scenarios() {
    if !e2e_accounts::configured(&[&SAFE, &MODULE]) {
        return;
    }
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(scenarios())
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn scenarios() {
    let fork_rpc = std::env::var("ORBIT_E2E_RPC_MAINNET")
        // A full node that serves the fork's block for the whole run.
        .unwrap_or_else(|_| "https://mainnet.gateway.tenderly.co".to_string());
    let anvil = Anvil::new()
        .fork(&fork_rpc)
        .arg("--hardfork")
        .arg("osaka")
        .try_spawn()
        .expect("anvil");
    let url = anvil.endpoint();
    let dir = tempfile::tempdir().unwrap();
    unsafe { std::env::set_var("E2E_PK", ANVIL_KEY0) };

    let mandate_path = dir.path().join("mandate.toml");
    let staleness_path = dir.path().join("staleness.json");
    let rootfile = e2e_accounts::legacy_rootfile_for(&SAFE, dir.path());
    let rootfile = rootfile.display();
    let toml_cfg = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"
dev_mode = true
staleness_file = "{staleness}"

[owner]
port = 0
token_file = "{token}"

[signer]
type = "private_key"
env = "E2E_PK"

[rpc_urls]
mainnet = "{url}"

[dev_rpc_urls]
mainnet = "{url}"

[safes.uniswap-x-filler]
chain = "mainnet"
safe = "{SAFE}"
module = "{MODULE}"
rootfile = "local:{rootfile}"
default_context = true
mandate_path = "{mandate}"
"#,
        db = dir.path().join("e2e.db").display(),
        audit = dir.path().join("audit.jsonl").display(),
        staleness = staleness_path.display(),
        token = dir.path().join("owner-token").display(),
        mandate = mandate_path.display(),
    );
    let settings: Settings = toml::from_str(&toml_cfg).unwrap();
    let machine = "uniswap-x-filler";
    let cfg = settings.machines[machine].clone();

    // Deps
    let mut libraries = BTreeMap::new();
    libraries.insert(
        machine.to_string(),
        InstructionLibrary::load(
            cfg.rootfile
                .as_ref()
                .expect("test fixture configures a rootfile"),
        )
        .await
        .unwrap(),
    );
    let indexer = Arc::new(Mutex::new(
        IndexerStore::open(&dir.path().join("e2e.db")).unwrap(),
    ));
    let ctx = PipelineCtx {
        setup_cache: std::sync::Arc::new(orbit_mcp::setup::cache::VerificationCache::new()),
        send_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
        send_gate: orbit_mcp::writes::send_gate::SendGate::at(
            tempfile::tempdir().unwrap().keep().join("send.lock"),
        ),
        orbit_hook: std::sync::Arc::new(orbit_mcp::orbit_hook::OrbitHook::default()),
        settings: settings.clone(),
        providers: Providers::from_settings(&settings).await.unwrap(),
        libraries: Arc::new(libraries),
        rehearsal: indexer.clone().into(),
        indexer: indexer.clone(),
        wallet: build_wallet(&settings.signer, true).await.unwrap(),
        operator: Some(ANVIL_ADDR0.parse().unwrap()),
        receipts: Arc::new(SimReceiptStore::new(settings.mcp.sim_receipt_ttl_blocks)),
        forks: Arc::new(ForkManager::new()),
        audit: Arc::new(AuditLog::open(&dir.path().join("audit.jsonl")).unwrap()),
        tenderly: None,
        mandates: Arc::new(MandateRegistry::new(&settings)),
        staleness: Arc::new(FileStaleness {
            path: Some(staleness_path.clone()),
        }),
        quotes: Arc::new(orbit_mcp::quotes::QuoteStore::new(30)),
        adapters: vec![],
        feed: orbit_mcp::feed::FeedCache::new(),
        provenance: std::sync::Arc::default(),
        severity: Arc::new(StaticSeverity(orbit_mcp::policy::Severity::Normal)),
    };
    let provider = ctx.providers.get("mainnet").unwrap();
    let operator: Address = ANVIL_ADDR0.parse().unwrap();

    // On-chain setup: operator + 1000 USDC in the Safe
    let safe: Address = SAFE.parse().unwrap();
    let module_addr: Address = MODULE.parse().unwrap();
    let usdc: Address = USDC.parse().unwrap();
    impersonated_send(
        provider,
        safe,
        module_addr,
        IMakinaXModule::addOperatorCall {
            newOperator: operator,
        }
        .abi_encode(),
    )
    .await;
    // Register a USDC/USD feed route (Chainlink mainnet aggregator) so the
    // policy engine can price actions; the live module ships with no feeds.
    let usdc_usd_feed: Address = "0x8fFfFfd4AfB6115b954Bd326cbe7B4BA576818f6"
        .parse()
        .unwrap();
    impersonated_send(
        provider,
        safe,
        module_addr,
        orbit_mcp::chain::module::IOracleRegistry::setFeedRouteCall {
            token: usdc,
            feed1: usdc_usd_feed,
            stalenessThreshold1: U256::from(259_200u64), // 3 days: fork time drifts
            feed2: Address::ZERO,
            stalenessThreshold2: U256::ZERO,
        }
        .abi_encode(),
    )
    .await;

    give_usdc(provider, usdc, safe, U256::from(1_000_000_000u64)).await;
    // seed a snapshot (NAV context for the policy block)
    let lib = ctx.lib(machine).unwrap();
    let _ =
        orbit_mcp::portfolio::refresh_snapshot(machine, &cfg, lib, provider, None, &indexer, 60)
            .await
            .unwrap();
    // The live Safe also holds tokens no feed prices (tokenized stocks), which
    // make its value unverifiable; on the fork they leave the Safe and the
    // reading is taken again.
    let first = indexer
        .lock()
        .unwrap()
        .latest_snapshot(machine)
        .unwrap()
        .unwrap();
    let balances: serde_json::Value = serde_json::from_str(&first.balances_json).unwrap();
    for b in balances.as_array().into_iter().flatten() {
        let token = b["address"].as_str().or_else(|| b["token"].as_str());
        if let (false, Some(token)) = (b["pricing_issue"].is_null(), token) {
            let token: Address = token.parse().unwrap();
            for _ in 0..4 {
                let held = IERC20::new(token, provider)
                    .balanceOf(safe)
                    .call()
                    .await
                    .unwrap();
                if held == U256::ZERO {
                    break;
                }
                impersonated_send(
                    provider,
                    safe,
                    token,
                    IERC20::transferCall {
                        to: Address::repeat_byte(0xde),
                        amount: held,
                    }
                    .abi_encode(),
                )
                .await;
            }
            if IERC20::new(token, provider)
                .balanceOf(safe)
                .call()
                .await
                .unwrap()
                > U256::ZERO
            {
                let _: serde_json::Value = provider
                    .raw_request("anvil_setCode".into(), (token, "0x60206000f3"))
                    .await
                    .expect("setCode");
            }
        }
    }
    let _ =
        orbit_mcp::portfolio::refresh_snapshot(machine, &cfg, lib, provider, None, &indexer, 60)
            .await
            .unwrap();

    // Owner endpoint
    // Ceremony-only substrate: this fork test builds its PipelineCtx by hand
    // (the console routes answer a named 503 here).
    let port = owner::spawn(
        owner::Substrate::CeremonyOnly(std::sync::Arc::new(std::sync::RwLock::new(ctx.clone()))),
        0,
    )
    .await
    .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token"))
        .unwrap()
        .trim()
        .to_string();
    let http = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{}", port);

    // ── (a) no mandate ⇒ execute refuses typed; simulate carries the error ──
    let sim = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &supply_call("100000000"),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    assert!(sim.success);
    assert_eq!(sim.policy.as_ref().unwrap()["error"], "mandate_required");
    let res = pipeline::execute_with_policy(
        &ctx,
        machine,
        &supply_call("100000000"),
        core(&sim.sim_receipt.id, "a-1"),
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await;
    assert!(
        matches!(res, Err(Error::MandateRequired(_))),
        "invariant 1: {:?}",
        res.err()
    );

    // Activate mandate v1: per_tx 500, daily 2000, confirm above 250/1000
    write_mandate(
        &mandate_path,
        &mandate_toml(1, "500", "2000", "250", "1000"),
    );

    // ── (b) small action within caps → allow → executes; spend recorded ────
    let sim_b = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &supply_call("100000000"),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let policy_b = sim_b.policy.as_ref().unwrap();
    assert_eq!(policy_b["verdict"], "allow", "policy: {}", policy_b);
    assert_eq!(policy_b["mandate_version"], 1);
    assert_eq!(
        policy_b["policy_is_primary"], true,
        "OPEN mode: policy is primary"
    );
    let out = pipeline::execute_with_policy(
        &ctx,
        machine,
        &supply_call("100000000"),
        core(&sim_b.sim_receipt.id, "b-1"),
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let ExecOutcome::Executed(exec_b) = out else {
        panic!("expected executed, got pending")
    };
    assert_eq!(exec_b.status, "success");
    let spends = indexer.lock().unwrap().spends_since(machine, 0).unwrap();
    assert_eq!(spends.len(), 1, "increase must consume daily budget");

    // portfolio policy block
    let block = pipeline::portfolio_policy_block(&ctx, machine, &cfg, "OPEN", None).await;
    assert_eq!(block["active"], true);
    assert_eq!(block["mandate_version"], 1);
    assert_eq!(block["pending_confirmations"], 0);

    // Coherence guard on the composed path: the evaluation record and the read
    // surface describe governance with the same value, produced by a real
    // simulate against a real fork. This fleet is single-safe and per-chain.
    let sim_governance = &sim_b
        .policy
        .as_ref()
        .expect("the record has a policy block")["governance"];
    assert!(
        sim_governance.is_object(),
        "the evaluation record named no governing document: {sim_governance}"
    );
    assert_eq!(
        sim_governance, &block["governance"],
        "the evaluation record and the portfolio block described DIFFERENT governance"
    );
    assert_eq!(sim_governance["schema"], "per_chain");
    assert_eq!(sim_governance["version"], 1);
    assert_eq!(sim_governance["enforced"], true);
    // Deliberately absent on this schema: per-chain activation records a
    // timestamp, never a recovered signer.
    assert!(sim_governance["activated_by"].is_null());
    // The alias every operator note reads is the stamp's own version.
    assert_eq!(block["mandate_version"], sim_governance["version"]);

    // ── (c) above confirm threshold → pending → approve via HTTP → executes ─
    let sim_c = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &supply_call("300000000"),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    assert_eq!(sim_c.policy.as_ref().unwrap()["verdict"], "needs_review");
    let out = pipeline::execute_with_policy(
        &ctx,
        machine,
        &supply_call("300000000"),
        core(&sim_c.sim_receipt.id, "c-1"),
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let ExecOutcome::PendingConfirmation {
        pending_id, reason, ..
    } = out
    else {
        panic!("expected pending confirmation")
    };
    assert!(reason.contains("review threshold"), "{}", reason);
    let r = http
        .post(format!("{}/api/confirmations/{}/approve", base, pending_id))
        .bearer_auth(&token)
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    // DIA-3418: the owner token alone never approves; the approval then runs the function the
    // route runs once the owner's signature passes (covered in tests/owner_endpoint.rs).
    assert_eq!(r.status(), 403, "{:?}", r.text().await);
    pipeline::run_confirmed(
        &ctx,
        &pending_id,
        &pipeline::ReviewResolution::owner_page("approved"),
    )
    .await
    .expect("the approved action runs");
    let row = indexer
        .lock()
        .unwrap()
        .get_pending(&pending_id)
        .unwrap()
        .unwrap();
    assert_eq!(row.status, "executed");
    let exec_row = indexer
        .lock()
        .unwrap()
        .get_execution(&pending_id)
        .unwrap()
        .unwrap();
    assert_eq!(exec_row.initiator, "human_confirmed");

    // full audit chain for the confirmed action
    let audit_content = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
    let outcomes: Vec<String> = audit_content
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .map(|v| v["outcome"].as_str().unwrap_or_default().to_string())
        .collect();
    let expected_chain = [
        "simulated",
        "policy_evaluated",
        "confirmation_queued",
        "confirmation_approved",
        "signature_requested",
        "broadcast",
        "executed",
    ];
    let mut cursor = 0;
    for o in &outcomes {
        if cursor < expected_chain.len() && o == expected_chain[cursor] {
            cursor += 1;
        }
    }
    assert_eq!(
        cursor,
        expected_chain.len(),
        "audit chain incomplete: {:?}",
        outcomes
    );

    // ── (d) reject path ─────────────────────────────────────────────────────
    let sim_d = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &supply_call("300000000"),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let out = pipeline::execute_with_policy(
        &ctx,
        machine,
        &supply_call("300000000"),
        core(&sim_d.sim_receipt.id, "d-1"),
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let ExecOutcome::PendingConfirmation {
        pending_id: d_id, ..
    } = out
    else {
        panic!("expected pending")
    };
    let r = http
        .post(format!("{}/api/confirmations/{}/reject", base, d_id))
        .bearer_auth(&token)
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(
        indexer
            .lock()
            .unwrap()
            .get_pending(&d_id)
            .unwrap()
            .unwrap()
            .status,
        "objected"
    );
    // rejected pending cannot be run
    assert!(
        pipeline::run_confirmed(
            &ctx,
            &d_id,
            &pipeline::ReviewResolution::owner_page("approved")
        )
        .await
        .is_err()
    );

    // ── (e) daily cap exhaustion → deny with remaining budget ───────────────
    // spent so far: 100 (b) + 300 (c) = 400. v2 daily cap: 450 → next 100 denied.
    // The review threshold must sit strictly below its cap or the mandate is
    // refused as a dead review rail, so it drops with the cap.
    write_mandate(&mandate_path, &mandate_toml(2, "500", "450", "250", "400"));
    let sim_e = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &supply_call("100000000"),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let pe = sim_e.policy.as_ref().unwrap();
    assert_eq!(pe["verdict"], "deny", "policy: {}", pe);
    assert_eq!(pe["rule"], "caps.daily_deployment");
    assert_eq!(pe["mandate_version"], 2, "hot-reload picked up v2");
    let explanation = pe["explanation"].as_str().unwrap();
    assert!(
        explanation.contains("50.00"),
        "remaining budget in explanation: {}",
        explanation
    );
    let res = pipeline::execute_with_policy(
        &ctx,
        machine,
        &supply_call("100000000"),
        core(&sim_e.sim_receipt.id, "e-1"),
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await;
    assert!(
        matches!(res, Err(Error::PolicyDenied { .. })),
        "invariant 3 deny at execute: {:?}",
        res.err()
    );

    // ── (f) staleness L1 blocks increase, allows the withdraw (exit) ────────
    // restore roomy caps (v3), then set feed age between l1 and l2
    write_mandate(
        &mandate_path,
        &mandate_toml(3, "500", "2000", "250", "1000"),
    );
    std::fs::write(
        &staleness_path,
        format!("{{\"{}\": {{\"age_s\": 7200}}}}", machine),
    )
    .unwrap();
    let sim_f = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &supply_call("50000000"),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let pf = sim_f.policy.as_ref().unwrap();
    assert_eq!(pf["verdict"], "deny");
    assert_eq!(pf["rule"], "staleness.l1");
    assert_eq!(pf["staleness_tier"], "l1");
    // …but the exit executes
    let sim_w = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &withdraw_call("50000000"),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let pw = sim_w.policy.as_ref().unwrap();
    assert_eq!(pw["verdict"], "allow", "exit under L1: {}", pw);
    assert_eq!(pw["classification"], "exit");
    let out = pipeline::execute_with_policy(
        &ctx,
        machine,
        &withdraw_call("50000000"),
        core(&sim_w.sim_receipt.id, "f-1"),
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let ExecOutcome::Executed(exec_f) = out else {
        panic!("exit should execute under L1")
    };
    assert_eq!(exec_f.status, "success");
    std::fs::write(&staleness_path, "{}").unwrap(); // clear staleness

    // ── (g) proposals: loosening vs tightening flagged; approval activates ──
    let answers_loose: BTreeMap<String, String> = [
        ("per_tx", "1000"), // loosening vs 500
        ("daily_deployment", "2000"),
        ("actions_per_hour", "20"),
        ("actions_per_day", "40"),
        ("review_mode", "veto_window"),
        ("review_above_per_tx", "250"),
        ("review_above_daily", "1000"),
        ("deny_debt", "no"),
        ("concentration_pct", "100"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let active = ctx.mandates.active_per_chain(machine, "OPEN").unwrap();
    let proposed = orbit_mcp::policy::interview::mandate_from_answers(
        machine,
        &answers_loose,
        active.mandate.version,
        "OPEN",
    )
    .unwrap();
    let diff = orbit_mcp::policy::diff_mandates(Some(&active), &proposed);
    assert!(
        diff.loosenings.contains(&"caps.per_tx".to_string()),
        "loosening flagged"
    );
    let now = chrono::Utc::now().timestamp();
    indexer
        .lock()
        .unwrap()
        .insert_proposal(&orbit_mcp::indexer::MandateProposal {
            id: "mp_loose".into(),
            machine: machine.into(),
            mandate_toml: toml::to_string_pretty(&proposed).unwrap(),
            diff_json: serde_json::to_string(&diff).unwrap(),
            created_unix: now,
            expires_unix: now + 3600,
            status: "pending".into(),
        })
        .unwrap();
    // Token-only activation is refused (security rail — the token is
    // agent-readable). The refusal carries the exact message to sign.
    let r = http
        .post(format!("{}/api/proposals/mp_loose/approve", base))
        .bearer_auth(&token)
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "token-only activation must refuse");
    let refusal: serde_json::Value = r.json().await.unwrap();
    assert_eq!(refusal["error"], "owner_signature_required");
    let message_to_sign = refusal["message_to_sign"].as_str().unwrap().to_string();

    // Add a Safe owner we control (impersonated self-call — legit admin) and
    // activate with its signature.
    let activation_owner = alloy::signers::local::PrivateKeySigner::random();
    {
        alloy::sol! {
            function addOwnerWithThreshold(address owner, uint256 _threshold) external;
        }
        let data = addOwnerWithThresholdCall {
            owner: activation_owner.address(),
            _threshold: U256::from(1u64),
        }
        .abi_encode();
        impersonated_send(provider, safe, safe, data).await;
    }
    // Orbit acts only for a Safe whose owner wallets it has on record (the
    // owner pin); on the fork it is recorded from the fork's own answer.
    {
        alloy::sol! {
            #[sol(rpc)]
            interface ISafeOwners {
                function getOwners() external view returns (address[]);
            }
        }
        let owners = ISafeOwners::new(safe, provider)
            .getOwners()
            .call()
            .await
            .unwrap();
        let pin = orbit_mcp::onboard::owner_pin::OwnerPin::new(
            1,
            safe,
            &owners,
            1,
            orbit_mcp::onboard::owner_pin::PinSource::Reference,
        )
        .unwrap();
        let state = ctx.settings.state_dir();
        if orbit_mcp::onboard::owner_pin::save_first(&state, "mainnet", &pin).is_err() {
            orbit_mcp::onboard::owner_pin::replace_unreadable(&state, &pin).expect("owner pin");
        }
    }
    use alloy::signers::SignerSync;
    let sig = activation_owner
        .sign_message_sync(message_to_sign.as_bytes())
        .unwrap();
    let r = http
        .post(format!("{}/api/proposals/mp_loose/approve", base))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "signature": format!("0x{}", alloy::primitives::hex::encode(sig.as_bytes())) }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "{:?}", r.text().await);
    let active = ctx.mandates.active_per_chain(machine, "OPEN").unwrap();
    assert_eq!(active.caps.per_tx, "1000", "approved loosening active");
    assert_eq!(active.mandate.version, 4);
    assert!(active.mandate.activated_at.is_some());

    // tightening flagged differently
    let mut answers_tight = answers_loose.clone();
    answers_tight.insert("per_tx".into(), "200".into());
    // The review threshold has to stay below the cap, so it tightens with it.
    answers_tight.insert("review_above_per_tx".into(), "150".into());
    let proposed_t =
        orbit_mcp::policy::interview::mandate_from_answers(machine, &answers_tight, 4, "OPEN")
            .unwrap();
    let diff_t = orbit_mcp::policy::diff_mandates(Some(&active), &proposed_t);
    assert!(diff_t.tightenings.contains(&"caps.per_tx".to_string()));
    assert!(!diff_t.loosenings.contains(&"caps.per_tx".to_string()));

    // ── (h) review lifecycle: veto window, attested approval, explicit expiry ──
    // Scenario (h) executes three more 300-USDC supplies; top the Safe up again.
    let held = IERC20::new(usdc, provider)
        .balanceOf(safe)
        .call()
        .await
        .unwrap();
    give_usdc(provider, usdc, safe, held + U256::from(2_000_000_000u64)).await;
    let review_mandate = |version: u64, mode: &str, window_s: u64| {
        format!(
            r#"
[mandate]
version = {version}
machine = "uniswap-x-filler"

[caps]
per_tx = "500"
daily_deployment = "5000"

[cadence]
max_actions_per_hour = 20
max_actions_per_day = 40

[review]
mode = "{mode}"
above_per_tx = "250"
above_daily = "4000"
window_s = {window_s}
expiry_multiplier = 6

[scope]
allow_debt_positions = false
"#
        )
    };
    write_mandate(&mandate_path, &review_mandate(5, "veto_window", 1));

    // Above-threshold action → veto-window review with a resolve_after.
    let sim_h1 = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &supply_call("300000000"),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let out = pipeline::execute_with_policy(
        &ctx,
        machine,
        &supply_call("300000000"),
        core(&sim_h1.sim_receipt.id, "h-1"),
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let ExecOutcome::PendingConfirmation {
        pending_id: h_id,
        approve_hint,
        ..
    } = out
    else {
        panic!("expected veto-window review")
    };
    // These runs target the dev fork (ExecTarget::Dev), so the agent-facing
    // hint is the practice-run sentence.
    assert!(approve_hint.contains("Practice run"), "{approve_hint}");
    let item = indexer.lock().unwrap().get_pending(&h_id).unwrap().unwrap();
    assert_eq!(item.mode, "veto_window");
    let resolve_after = item.resolve_after.expect("veto items carry resolve_after");

    // The scheduler step: not due before the window; due + auto-executes after.
    assert!(
        indexer
            .lock()
            .unwrap()
            .due_veto_reviews(resolve_after - 1)
            .unwrap()
            .is_empty()
    );
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    let due = indexer
        .lock()
        .unwrap()
        .due_veto_reviews(chrono::Utc::now().timestamp())
        .unwrap();
    assert!(due.iter().any(|d| d.id == h_id), "veto item must be due");
    let exec = pipeline::run_confirmed(&ctx, &h_id, &pipeline::ReviewResolution::veto_elapsed())
        .await
        .expect("no objection → executes at resolve_after");
    assert_eq!(exec.status, "success");
    // Fresh sim at execution time: the receipt consumed was issued after the
    // window elapsed.
    assert!(chrono::Utc::now().timestamp() >= resolve_after);

    // Objection path: a second veto item, objected before the window → cancelled.
    let sim_h2 = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &supply_call("300000000"),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let out = pipeline::execute_with_policy(
        &ctx,
        machine,
        &supply_call("300000000"),
        core(&sim_h2.sim_receipt.id, "h-2"),
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let ExecOutcome::PendingConfirmation {
        pending_id: h2_id, ..
    } = out
    else {
        panic!("expected review")
    };
    let r = http
        .post(format!("{}/api/confirmations/{}/reject", base, h2_id))
        .bearer_auth(&token)
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(
        indexer
            .lock()
            .unwrap()
            .get_pending(&h2_id)
            .unwrap()
            .unwrap()
            .status,
        "objected"
    );
    assert!(
        pipeline::run_confirmed(&ctx, &h2_id, &pipeline::ReviewResolution::veto_elapsed())
            .await
            .is_err(),
        "an objected item must never execute"
    );

    // Attested approval (the record_review_outcome shape): the verbatim user
    // quote lands in the audit ledger with the execution.
    let sim_h3 = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &supply_call("300000000"),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let out = pipeline::execute_with_policy(
        &ctx,
        machine,
        &supply_call("300000000"),
        core(&sim_h3.sim_receipt.id, "h-3"),
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let ExecOutcome::PendingConfirmation {
        pending_id: h3_id, ..
    } = out
    else {
        panic!("expected review")
    };
    // DIA-3422: the agent's relayed approval is a request, never authority:
    // recorded with its quote, the review stays pending, the agent's source
    // is refused, and only the owner's confirmation (here the owner page's
    // path) runs it.
    let pending_h3 = ctx
        .indexer
        .lock()
        .unwrap()
        .get_pending(&h3_id)
        .unwrap()
        .unwrap();
    pipeline::agent_approval::request(
        &ctx,
        &pending_h3,
        pipeline::agent_approval::Attestation {
            user_message_quote: "yes, go ahead with the 300 supply".into(),
            channel: "telegram:@ale".into(),
            timestamp: "2026-07-09T10:00:00Z".into(),
        },
        chrono::Utc::now().timestamp(),
    )
    .map_err(|r| r.sentence())
    .expect("the request is recorded");
    let relayed = pipeline::ReviewResolution {
        source: pipeline::agent_approval::BY.into(),
        outcome: "approved".into(),
        user_message_quote: Some("yes, go ahead with the 300 supply".into()),
        channel: Some("telegram:@ale".into()),
        timestamp: Some("2026-07-09T10:00:00Z".into()),
        signed_call_digest: None,
    };
    assert!(
        pipeline::run_confirmed(&ctx, &h3_id, &relayed)
            .await
            .is_err()
    );
    assert_eq!(
        ctx.indexer
            .lock()
            .unwrap()
            .get_pending(&h3_id)
            .unwrap()
            .unwrap()
            .status,
        "pending",
        "the chat quote did not run"
    );
    let exec = pipeline::run_confirmed(
        &ctx,
        &h3_id,
        &pipeline::ReviewResolution::owner_page("approved"),
    )
    .await
    .unwrap();
    assert_eq!(exec.status, "success");

    // Explicit approval: nothing happens without a recorded approval; the
    // scheduler never picks explicit items; expiry cancels (window 1s × 6).
    write_mandate(&mandate_path, &review_mandate(6, "explicit_approval", 1));
    let sim_h4 = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &supply_call("300000000"),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let out = pipeline::execute_with_policy(
        &ctx,
        machine,
        &supply_call("300000000"),
        core(&sim_h4.sim_receipt.id, "h-4"),
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let ExecOutcome::PendingConfirmation {
        pending_id: h4_id,
        approve_hint,
        ..
    } = out
    else {
        panic!("expected explicit review")
    };
    // Dev-fork target: the practice-run sentence (see the veto case above).
    assert!(approve_hint.contains("Practice run"), "{approve_hint}");
    assert!(
        indexer
            .lock()
            .unwrap()
            .due_veto_reviews(chrono::Utc::now().timestamp() + 999_999)
            .unwrap()
            .is_empty(),
        "explicit items are never auto-executed"
    );
    tokio::time::sleep(std::time::Duration::from_secs(7)).await;
    let _ = indexer
        .lock()
        .unwrap()
        .list_pending(Some(machine), chrono::Utc::now().timestamp())
        .unwrap();
    assert_eq!(
        indexer
            .lock()
            .unwrap()
            .get_pending(&h4_id)
            .unwrap()
            .unwrap()
            .status,
        "expired",
        "unapproved explicit items expire"
    );

    // Audit reconstruction: the veto item's full lifecycle from ledger rows.
    let audit_text = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
    let lines: Vec<&str> = audit_text.lines().filter(|l| l.contains(&h_id)).collect();
    assert!(
        lines
            .iter()
            .any(|l| l.contains("confirmation_queued") && l.contains("veto_window")),
        "created row: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.contains("veto_window_elapsed")),
        "resolution row: {lines:?}"
    );
    assert!(
        audit_text.contains("yes, go ahead with the 300 supply")
            && audit_text.contains("telegram:@ale"),
        "attested quote must be in the ledger verbatim"
    );

    println!("policy E2E (a)-(h) complete");
}
