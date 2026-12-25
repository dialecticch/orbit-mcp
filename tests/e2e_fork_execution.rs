#![cfg(feature = "write")]
//! Fork E2E: the full write pipeline against an anvil fork of mainnet using
//! the live machine's real rootfile. Requires `anvil` on PATH and a mainnet
//! RPC (env ORBIT_E2E_RPC_MAINNET, default publicnode).
//!
//! Run: cargo test --test e2e_fork_execution -- --ignored --nocapture
//! Env: ORBIT_E2E_SAFE, ORBIT_E2E_MAINNET_LEGACY_MODULE  the machine's Safe and module. The two
//!      mainnet-fork tests need both and skip without them; the local-anvil tests need neither.

// Integration tests are separate crates, so lib.rs's crate-level allow does not
// reach here. This helper threads the write path's collaborators explicitly.
#![allow(clippy::too_many_arguments)]

use orbit_mcp::chain::ProvidersExt as _;
use std::sync::{Arc, Mutex};

use alloy::{
    network::TransactionBuilder,
    node_bindings::Anvil,
    primitives::{Address, TxKind, U256},
    providers::Provider,
    rpc::types::TransactionRequest,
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
    instructions::InstructionLibrary,
    portfolio::refresh_snapshot,
    settings::Settings,
    writes::{
        CallSpec, ExecTarget, ExecuteArgsCore, ForkManager, SimBackend, SimReceiptStore,
        build_call, execute, simulate,
    },
};

#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

static SAFE: E2eAccount = E2eAccount::new("ORBIT_E2E_SAFE");
static MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_LEGACY_MODULE");
/// The module in the tests that reach no deployed module: a plain local anvil, or no chain at all.
const LOCAL_MODULE: &str = "0x5AfE00000000000000000000000000000000b001";
const A_ETH_USDC: &str = "0x98C23E9d8f34FEFb1B7BD6a91B7FF122F4e16F5c";
const USDC: &str = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48";
/// anvil default account 0.
const ANVIL_KEY0: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
const ANVIL_ADDR0: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";

/// The machine under test, on a fork of mainnet.
fn fork_settings(anvil_url: &str, dir: &std::path::Path) -> Settings {
    let rootfile = e2e_accounts::legacy_rootfile_for(&SAFE, dir);
    settings_for(
        anvil_url,
        dir,
        &SAFE,
        &MODULE,
        &rootfile.display().to_string(),
    )
}

/// The same configuration over the fixture rootfile and its placeholder accounts.
fn local_settings(anvil_url: &str, dir: &std::path::Path) -> Settings {
    let rootfile = format!(
        "{}/tests/fixtures/uniswap-x-filler-20260617.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    settings_for(
        anvil_url,
        dir,
        e2e_accounts::PLACEHOLDER_SAFE,
        LOCAL_MODULE,
        &rootfile,
    )
}

fn settings_for(
    anvil_url: &str,
    dir: &std::path::Path,
    safe: &str,
    module: &str,
    rootfile: &str,
) -> Settings {
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"
dev_mode = true

[signer]
type = "private_key"
env = "E2E_PK"

[rpc_urls]
mainnet = "{anvil_url}"

[dev_rpc_urls]
mainnet = "{anvil_url}"

[safes.uniswap-x-filler]
chain = "mainnet"
safe = "{safe}"
module = "{module}"
rootfile = "local:{rootfile}"
default_context = true

[safes.uniswap-x-filler.tracked_positions.1]
token = "{A_ETH_USDC}"
label = "aavev3.supply.USDC"
"#,
        db = dir.join("e2e.db").display(),
        audit = dir.join("audit.jsonl").display(),
    );
    toml::from_str(&toml).expect("fork settings parse")
}

/// FiatTokenV2_2 keeps balances (with the blacklist bit) at slot 9. The harness
/// adds to the recipient's USDC there instead of moving it from a holder.
const USDC_BALANCE_SLOT: u64 = 9;

/// Credit `to` with `amount` USDC on the fork (harness set-up, not a transfer).
async fn give_usdc<P: alloy::providers::Provider<alloy::network::Ethereum>>(
    provider: &P,
    usdc: Address,
    to: Address,
    amount: U256,
) {
    let want = IERC20::new(usdc, provider)
        .balanceOf(to)
        .call()
        .await
        .unwrap()
        + amount;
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
            (usdc, slot, alloy::primitives::B256::from(want)),
        )
        .await
        .expect("set USDC");
    assert_eq!(
        IERC20::new(usdc, provider)
            .balanceOf(to)
            .call()
            .await
            .unwrap(),
        want,
        "the fork's USDC balance slot moved"
    );
}

async fn impersonated_send<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    from: Address,
    to: Address,
    data: Vec<u8>,
) -> alloy::primitives::B256 {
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
    let tx = TransactionRequest::default()
        .with_from(from)
        .with_kind(TxKind::Call(to))
        .with_input(data);
    let hash: alloy::primitives::B256 = provider
        .raw_request("eth_sendTransaction".into(), (tx,))
        .await
        .expect("impersonated send");
    // anvil automines; wait for the receipt to be indexed.
    for _ in 0..50 {
        if let Ok(Some(r)) = provider.get_transaction_receipt(hash).await {
            assert!(r.status(), "impersonated tx reverted: {:?}", hash);
            return hash;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("no receipt for impersonated tx {:?}", hash);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn e2e_fork_execution() {
    if !e2e_accounts::configured(&[&SAFE, &MODULE]) {
        return;
    }
    let fork_rpc = std::env::var("ORBIT_E2E_RPC_MAINNET")
        .unwrap_or_else(|_| "https://ethereum-rpc.publicnode.com".to_string());
    let anvil = Anvil::new()
        .fork(&fork_rpc)
        .arg("--hardfork")
        .arg("osaka")
        .try_spawn()
        .expect("anvil spawn (foundry installed?)");
    let url = anvil.endpoint();
    println!("anvil fork at {}", url);

    unsafe { std::env::set_var("E2E_PK", ANVIL_KEY0) };
    let dir = tempfile::tempdir().unwrap();
    let settings = fork_settings(&url, dir.path());
    let mandates = orbit_mcp::policy::registry::MandateRegistry::new(&settings);
    let cfg = &settings.machines["uniswap-x-filler"];
    let machine = "uniswap-x-filler";

    let safe: Address = SAFE.parse().unwrap();
    let module_addr: Address = MODULE.parse().unwrap();
    let operator: Address = ANVIL_ADDR0.parse().unwrap();
    let usdc: Address = USDC.parse().unwrap();
    let a_usdc: Address = A_ETH_USDC.parse().unwrap();

    let lib = InstructionLibrary::load(
        cfg.rootfile
            .as_ref()
            .expect("test fixture configures a rootfile"),
    )
    .await
    .expect("rootfile loads");
    let providers = Providers::from_settings(&settings)
        .await
        .expect("providers");
    let provider = providers.get("mainnet").expect("provider");
    let store = Arc::new(Mutex::new(
        IndexerStore::open(&dir.path().join("e2e.db")).unwrap(),
    ));
    let receipts = SimReceiptStore::new(settings.mcp.sim_receipt_ttl_blocks);
    let forks = ForkManager::new();
    let audit = orbit_mcp::safety::AuditLog::open(&dir.path().join("audit.jsonl")).unwrap();
    let wallet = build_wallet(&settings.signer, settings.mcp.dev_mode)
        .await
        .expect("wallet")
        .expect("signer configured");

    // ── Setup: authorize the test operator + fund the Safe with USDC ──────
    let add_op = IMakinaXModule::addOperatorCall {
        newOperator: operator,
    }
    .abi_encode();
    impersonated_send(provider, safe, module_addr, add_op).await;

    give_usdc(provider, usdc, safe, U256::from(100_000_000u64)).await;

    let a_usdc_before = IERC20::new(a_usdc, provider)
        .balanceOf(safe)
        .call()
        .await
        .unwrap();
    let pre_snapshot = refresh_snapshot(machine, cfg, &lib, provider, None, &store, 60)
        .await
        .unwrap();
    let pre_value: f64 = pre_snapshot.positions[0].value.parse().unwrap();

    // ── Supply: simulate (fork backend) → execute ─────────────────────────
    let supply = CallSpec::ManagePosition {
        mgmt_action: "aavev3.add_collateral.USDC".into(),
        mgmt_params: [(
            "amount_to_deposit".to_string(),
            orbit_mcp::instructions::builder::ParamValue::Str("100000000".into()),
        )]
        .into_iter()
        .collect(),
        acct_action: None,
        acct_params: Default::default(),
    };
    let built = build_call(cfg, &lib, &supply).unwrap();

    let sim = simulate(
        machine,
        cfg,
        &built,
        operator,
        SimBackend::Fork,
        &providers,
        &forks,
        &receipts,
        &settings,
        None,
        orbit_mcp::writes::ExecTarget::Dev,
    )
    .await
    .unwrap();
    println!(
        "supply sim: {}",
        serde_json::to_string_pretty(&sim).unwrap()
    );
    assert!(sim.success, "simulation failed: {:?}", sim.error);
    assert_eq!(sim.operating_mode, "OPEN");
    assert!(sim.gas_estimate.unwrap_or(0) > 0);
    assert!(sim.sim_receipt.id.starts_with("sim_"));
    // fork backend reports the Safe's USDC outflow
    let usdc_diff = sim
        .balance_diffs
        .iter()
        .find(|d| d.token.to_lowercase() == USDC.to_lowercase())
        .expect("USDC diff present");
    assert_eq!(usdc_diff.delta, "-100000000");

    // Negative: execute WITHOUT a receipt (fresh key) → typed SimulationRequired.
    let no_sim = execute(
        machine,
        cfg,
        &lib,
        &built,
        &ExecuteArgsCore {
            sim_receipt: "sim_never_issued".into(),
            idempotency_key: "neg-no-sim".into(),
            initiator: "agent".into(),
            target: ExecTarget::Dev,
        },
        &wallet,
        operator,
        &forks,
        &receipts,
        &store,
        &audit,
        &settings,
        None,
        false, // not a declared exit
        None,  // no policy classification
        &mandates,
        "OPEN",
        &std::sync::Arc::new(tokio::sync::Mutex::new(())),
        &orbit_mcp::writes::send_gate::SendGate::at(
            tempfile::tempdir().unwrap().keep().join("send.lock"),
        ),
        &std::sync::Arc::new(orbit_mcp::orbit_hook::OrbitHook::default()),
        // No preflight budget threaded here; each call takes its own fresh live
        // estimate, which on this fork is the live chain.
        None,
        &Default::default(),
        None,  // request_digest
        false, // not a close
    )
    .await;
    assert!(
        matches!(no_sim, Err(Error::SimulationRequired)),
        "got {:?}",
        no_sim.err()
    );

    // Negative: mainnet target with a DEV signer → refused at the signer check.
    let mainnet_refused = execute(
        machine,
        cfg,
        &lib,
        &built,
        &ExecuteArgsCore {
            sim_receipt: sim.sim_receipt.id.clone(),
            idempotency_key: "neg-mainnet".into(),
            initiator: "agent".into(),
            target: ExecTarget::Mainnet,
        },
        &wallet,
        operator,
        &forks,
        &receipts,
        &store,
        &audit,
        &settings,
        None,
        false, // not a declared exit
        None,  // no policy classification
        &mandates,
        "OPEN",
        &std::sync::Arc::new(tokio::sync::Mutex::new(())),
        &orbit_mcp::writes::send_gate::SendGate::at(
            tempfile::tempdir().unwrap().keep().join("send.lock"),
        ),
        &std::sync::Arc::new(orbit_mcp::orbit_hook::OrbitHook::default()),
        // No preflight budget threaded here; each call takes its own fresh live
        // estimate, which on this fork is the live chain.
        None,
        &Default::default(),
        None,  // request_digest
        false, // not a close
    )
    .await;
    assert!(
        matches!(mainnet_refused, Err(Error::MainnetDevSigner)),
        "got {:?}",
        mainnet_refused.err()
    );

    // Execute for real (dev target = the attached fork).
    let exec = execute(
        machine,
        cfg,
        &lib,
        &built,
        &ExecuteArgsCore {
            sim_receipt: sim.sim_receipt.id.clone(),
            idempotency_key: "supply-1".into(),
            initiator: "agent".into(),
            target: ExecTarget::Dev,
        },
        &wallet,
        operator,
        &forks,
        &receipts,
        &store,
        &audit,
        &settings,
        None,
        false, // not a declared exit
        None,  // no policy classification
        &mandates,
        "OPEN",
        &std::sync::Arc::new(tokio::sync::Mutex::new(())),
        &orbit_mcp::writes::send_gate::SendGate::at(
            tempfile::tempdir().unwrap().keep().join("send.lock"),
        ),
        &std::sync::Arc::new(orbit_mcp::orbit_hook::OrbitHook::default()),
        // No preflight budget threaded here; each call takes its own fresh live
        // estimate, which on this fork is the live chain.
        None,
        &Default::default(),
        None,  // request_digest
        false, // not a close
    )
    .await
    .unwrap();
    println!(
        "supply exec: {}",
        serde_json::to_string_pretty(&exec).unwrap()
    );
    assert_eq!(exec.status, "success");
    assert!(!exec.duplicate);
    assert!(
        exec.decoded_events
            .iter()
            .any(|e| e["event"] == "PositionManaged")
    );

    // aEthUSDC increased.
    let a_usdc_after = IERC20::new(a_usdc, provider)
        .balanceOf(safe)
        .call()
        .await
        .unwrap();
    assert!(
        a_usdc_after > a_usdc_before,
        "{} !> {}",
        a_usdc_after,
        a_usdc_before
    );

    // Ledger row correct.
    let row = store
        .lock()
        .unwrap()
        .get_execution("supply-1")
        .unwrap()
        .unwrap();
    assert_eq!(row.status, "success");
    assert_eq!(row.initiator, "agent");
    assert_eq!(row.sim_receipt_id, sim.sim_receipt.id);
    assert_eq!(row.tx_hash, exec.tx_hash);

    // Idempotency: same key returns the original result, no re-execution.
    let dup = execute(
        machine,
        cfg,
        &lib,
        &built,
        &ExecuteArgsCore {
            sim_receipt: "sim_irrelevant".into(),
            idempotency_key: "supply-1".into(),
            initiator: "agent".into(),
            target: ExecTarget::Dev,
        },
        &wallet,
        operator,
        &forks,
        &receipts,
        &store,
        &audit,
        &settings,
        None,
        false, // not a declared exit
        None,  // no policy classification
        &mandates,
        "OPEN",
        &std::sync::Arc::new(tokio::sync::Mutex::new(())),
        &orbit_mcp::writes::send_gate::SendGate::at(
            tempfile::tempdir().unwrap().keep().join("send.lock"),
        ),
        &std::sync::Arc::new(orbit_mcp::orbit_hook::OrbitHook::default()),
        // No preflight budget threaded here; each call takes its own fresh live
        // estimate, which on this fork is the live chain.
        None,
        &Default::default(),
        None,  // request_digest
        false, // not a close
    )
    .await
    .unwrap();
    assert!(dup.duplicate);
    assert_eq!(dup.tx_hash, exec.tx_hash);

    // Portfolio reflects the position growth (execute() already refreshed).
    let post = store
        .lock()
        .unwrap()
        .latest_snapshot(machine)
        .unwrap()
        .unwrap();
    let positions: Vec<orbit_mcp::portfolio::PositionEntry> =
        serde_json::from_str(&post.positions_json).unwrap();
    let post_value: f64 = positions[0].value.parse().unwrap();
    assert!(
        post_value > pre_value + 99.0,
        "portfolio value {} !>> {}",
        post_value,
        pre_value
    );

    // ── Withdraw back ─────────────────────────────────────────────────────
    let withdraw = CallSpec::ManagePosition {
        mgmt_action: "aavev3.withdraw_collateral.USDC".into(),
        mgmt_params: [(
            "amount_collateral_to_withdraw".to_string(),
            orbit_mcp::instructions::builder::ParamValue::Str("100000000".into()),
        )]
        .into_iter()
        .collect(),
        acct_action: None,
        acct_params: Default::default(),
    };
    let built_w = build_call(cfg, &lib, &withdraw).unwrap();
    let sim_w = simulate(
        machine,
        cfg,
        &built_w,
        operator,
        SimBackend::Fork,
        &providers,
        &forks,
        &receipts,
        &settings,
        None,
        orbit_mcp::writes::ExecTarget::Dev,
    )
    .await
    .unwrap();
    assert!(sim_w.success, "withdraw sim failed: {:?}", sim_w.error);
    let exec_w = execute(
        machine,
        cfg,
        &lib,
        &built_w,
        &ExecuteArgsCore {
            sim_receipt: sim_w.sim_receipt.id.clone(),
            idempotency_key: "withdraw-1".into(),
            initiator: "agent".into(),
            target: ExecTarget::Dev,
        },
        &wallet,
        operator,
        &forks,
        &receipts,
        &store,
        &audit,
        &settings,
        None,
        false, // not a declared exit
        None,  // no policy classification
        &mandates,
        "OPEN",
        &std::sync::Arc::new(tokio::sync::Mutex::new(())),
        &orbit_mcp::writes::send_gate::SendGate::at(
            tempfile::tempdir().unwrap().keep().join("send.lock"),
        ),
        &std::sync::Arc::new(orbit_mcp::orbit_hook::OrbitHook::default()),
        // No preflight budget threaded here; each call takes its own fresh live
        // estimate, which on this fork is the live chain.
        None,
        &Default::default(),
        None,  // request_digest
        false, // not a close
    )
    .await
    .unwrap();
    assert_eq!(exec_w.status, "success");
    let usdc_back = IERC20::new(usdc, provider)
        .balanceOf(safe)
        .call()
        .await
        .unwrap();
    assert!(
        usdc_back >= U256::from(99_990_000u64),
        "USDC back: {}",
        usdc_back
    );
    let a_usdc_final = IERC20::new(a_usdc, provider)
        .balanceOf(safe)
        .call()
        .await
        .unwrap();
    assert!(a_usdc_final < a_usdc_after);

    // ── Negative: instruction NOT in the root → decoded merkle failure ────
    // Corrupt the MGMT instruction's merkle proof specifically (a byte flip in the
    // empty accounting instruction would be ignored: it is skipped when commands
    // are empty).
    let mgmt_action = lib.get("aavev3.add_collateral.USDC").unwrap();
    let params: orbit_mcp::instructions::builder::ParamMap = [(
        "amount_to_deposit".to_string(),
        orbit_mcp::instructions::builder::ParamValue::Str("100000000".into()),
    )]
    .into_iter()
    .collect();
    let mut tampered_inst =
        orbit_mcp::instructions::builder::build_instruction(mgmt_action, &params).unwrap();
    assert!(!tampered_inst.merkleProof.is_empty());
    tampered_inst.merkleProof[0][0] ^= 0xff;
    let empty_acct = IMakinaXModule::Instruction {
        positionId: tampered_inst.positionId,
        isDebt: tampered_inst.isDebt,
        groupId: tampered_inst.groupId,
        instructionType: 1,
        affectedTokens: vec![],
        positionTokens: vec![],
        commands: vec![],
        state: vec![],
        stateBitmap: 0,
        merkleProof: vec![],
    };
    let tampered = IMakinaXModule::managePositionCall {
        mgmt: tampered_inst,
        acct: empty_acct,
    }
    .abi_encode();
    let raw = CallSpec::Raw {
        to: MODULE.to_string(),
        data: format!("0x{}", alloy::primitives::hex::encode(&tampered)),
        value: None,
    };
    let built_raw = build_call(cfg, &lib, &raw).unwrap();
    let sim_bad = simulate(
        machine,
        cfg,
        &built_raw,
        operator,
        SimBackend::EthCall,
        &providers,
        &forks,
        &receipts,
        &settings,
        None,
        orbit_mcp::writes::ExecTarget::Dev,
    )
    .await
    .unwrap();
    assert!(!sim_bad.success);
    let err = sim_bad.error.expect("decoded error");
    println!("tampered sim error: {:?}", err);
    assert_eq!(err.code, "invalid_instruction_proof", "raw: {}", err.raw);
    assert!(err.known);
    assert_eq!(sim_bad.sim_receipt.id, "sim_failed");

    // ── Audit chain: sim → signature request → broadcast → executed ──────
    let audit_content = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
    let outcomes: Vec<(String, String)> = audit_content
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .map(|v| {
            (
                v["outcome"].as_str().unwrap_or_default().to_string(),
                v["params_json"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    // The supply execution's ordered chain, filtered by its sim receipt / key.
    let chain: Vec<&str> = outcomes
        .iter()
        .filter(|(_, p)| p.contains(&sim.sim_receipt.id) || p.contains("supply-1"))
        .map(|(o, _)| o.as_str())
        .collect();
    let expected_order = ["signature_requested", "broadcast", "executed"];
    let mut cursor = 0;
    for o in &chain {
        if cursor < expected_order.len() && *o == expected_order[cursor] {
            cursor += 1;
        }
    }
    assert_eq!(
        cursor,
        expected_order.len(),
        "audit chain incomplete; entries touching this execution: {:?}",
        chain
    );

    println!("fork E2E complete");
}

/// A dev signer must refuse mainnet regardless of any other condition.
#[tokio::test]
async fn mainnet_gate_requires_non_dev_signer() {
    let dir = tempfile::tempdir().unwrap();
    unsafe { std::env::set_var("E2E_PK", ANVIL_KEY0) };
    let settings = local_settings("http://127.0.0.1:1", dir.path()); // never dialed
    let mandates = orbit_mcp::policy::registry::MandateRegistry::new(&settings);

    let lib_path = format!(
        "{}/tests/fixtures/uniswap-x-filler-20260617.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    let lib =
        InstructionLibrary::load(&orbit_mcp::settings::RootfileSource::Local(lib_path.into()))
            .await
            .unwrap();
    let cfg = settings.machines["uniswap-x-filler"].clone();
    let built = build_call(
        &cfg,
        &lib,
        &CallSpec::Raw {
            to: LOCAL_MODULE.into(),
            data: "0x12345678".into(),
            value: None,
        },
    )
    .unwrap();

    let store = Arc::new(Mutex::new(
        IndexerStore::open(&dir.path().join("g.db")).unwrap(),
    ));
    let receipts = SimReceiptStore::new(20);
    let forks = ForkManager::new();
    let audit = orbit_mcp::safety::AuditLog::open(&dir.path().join("a.jsonl")).unwrap();
    let wallet = build_wallet(&settings.signer, true).await.unwrap().unwrap();
    let operator: Address = ANVIL_ADDR0.parse().unwrap();

    let res = execute(
        "uniswap-x-filler",
        &cfg,
        &lib,
        &built,
        &ExecuteArgsCore {
            sim_receipt: "sim_x".into(),
            idempotency_key: "gate-1".into(),
            initiator: "agent".into(),
            target: ExecTarget::Mainnet,
        },
        &wallet,
        operator,
        &forks,
        &receipts,
        &store,
        &audit,
        &settings,
        None,
        false, // not a declared exit
        None,  // no policy classification
        &mandates,
        "OPEN",
        &std::sync::Arc::new(tokio::sync::Mutex::new(())),
        &orbit_mcp::writes::send_gate::SendGate::at(
            tempfile::tempdir().unwrap().keep().join("send.lock"),
        ),
        &std::sync::Arc::new(orbit_mcp::orbit_hook::OrbitHook::default()),
        // No preflight budget threaded here; each call takes its own fresh live
        // estimate, which on this fork is the live chain.
        None,
        &Default::default(),
        None,  // request_digest
        false, // not a close
    )
    .await;
    assert!(
        matches!(res, Err(Error::MainnetDevSigner)),
        "got {:?}",
        res.err()
    );
}

/// With a non-dev signer, an active owner-signed mandate and not paused, mainnet
/// execution is authorized with no `allow_mainnet_writes` set anywhere. The gate
/// allows: execution proceeds past it to the sim-receipt check (a bogus receipt
/// yields `SimulationRequired`, never a mainnet-gate refusal), and flipping each
/// authorization condition swaps the refusal to that condition's reason.
///
/// A plain local anvil stands in for "mainnet" (the gate reads config + store,
/// and the only chain call before the receipt check is `eth_blockNumber`).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns a local anvil; run with --ignored"]
async fn mainnet_authorized_by_mandate_and_non_dev_signer_no_flag() {
    use orbit_mcp::policy::registry::MandateRegistry;
    use orbit_mcp::settings::{KeystoreSignerConfig, SignerConfig};

    let dir = tempfile::tempdir().unwrap();
    let anvil = Anvil::new()
        .try_spawn()
        .expect("anvil spawn (foundry installed?)");
    unsafe { std::env::set_var("E2E_PK", ANVIL_KEY0) };

    // A valid mandate for OPEN mode (a non-none review section is mandatory
    // outside WALLED). This is the go-live act that authorizes.
    let mandate_path = dir.path().join("mandate.toml");
    std::fs::write(
        &mandate_path,
        r#"
[mandate]
version = 1
machine = "uniswap-x-filler"
activated_at = "2026-07-10T00:00:00Z"

[caps]
per_tx = "500"
daily_deployment = "2000"

[cadence]
max_actions_per_hour = 4
max_actions_per_day = 12

[review]
mode = "veto_window"
above_per_tx = "400"
above_daily = "1900"
"#,
    )
    .unwrap();

    let mut settings = local_settings(&anvil.endpoint(), dir.path());
    // A MAINNET execution refuses while `dev_rpc_urls` covers its chain, so drop
    // the dev endpoint the shared fixture configures.
    settings.dev_rpc_urls.clear();
    // NON-DEV signer: the gate reads the config variant (Keystore is non-dev).
    // The dummy path is never read: `execute` is handed a wallet directly and
    // signing is never reached (the receipt check fails first).
    settings.signer = SignerConfig::Keystore(KeystoreSignerConfig {
        path: "/nonexistent/curator.json".into(),
        passphrase_file: None,
        passphrase_env: None,
        keychain_service: None,
    });
    settings
        .machines
        .get_mut("uniswap-x-filler")
        .unwrap()
        .mandate_path = Some(mandate_path.clone());
    // Not paused.
    assert!(!settings.mcp.execution_paused);
    // A live network's first agent action waits for the Safe's emergency stop.
    // Here a guardian is set up and the watchdog has been seen live for this
    // exact scope (the marker the gate writes, recorded below).
    settings
        .machines
        .get_mut("uniswap-x-filler")
        .unwrap()
        .guardian_address = Some(Address::repeat_byte(0x9a));

    let lib = InstructionLibrary::load(
        settings.machines["uniswap-x-filler"]
            .rootfile
            .as_ref()
            .expect("test fixture configures a rootfile"),
    )
    .await
    .unwrap();
    let cfg = settings.machines["uniswap-x-filler"].clone();
    let built = build_call(
        &cfg,
        &lib,
        &CallSpec::Raw {
            to: LOCAL_MODULE.into(),
            data: "0x12345678".into(),
            value: None,
        },
    )
    .unwrap();

    let store = Arc::new(Mutex::new(
        IndexerStore::open(&dir.path().join("g.db")).unwrap(),
    ));
    let receipts = SimReceiptStore::new(20);
    let forks = ForkManager::new();
    let audit = orbit_mcp::safety::AuditLog::open(&dir.path().join("a.jsonl")).unwrap();
    // The wallet object is a real signer but is never consulted before the
    // gate + receipt check; the gate authorizes off `settings.signer`.
    let wallet = build_wallet(
        &SignerConfig::PrivateKey(orbit_mcp::settings::PrivateKeySignerConfig {
            env: "E2E_PK".into(),
        }),
        true,
    )
    .await
    .unwrap()
    .unwrap();
    let operator: Address = ANVIL_ADDR0.parse().unwrap();
    let mandates = MandateRegistry::new(&settings);

    async fn exec_mainnet(
        settings: &Settings,
        mandates: &MandateRegistry,
        cfg: &orbit_mcp::settings::MachineConfig,
        lib: &InstructionLibrary,
        built: &orbit_mcp::writes::BuiltCall,
        wallet: &alloy::network::EthereumWallet,
        operator: Address,
        forks: &ForkManager,
        receipts: &SimReceiptStore,
        store: &Arc<Mutex<IndexerStore>>,
        audit: &orbit_mcp::safety::AuditLog,
        key: &str,
    ) -> Result<orbit_mcp::writes::ExecutionResult, Error> {
        let core = ExecuteArgsCore {
            sim_receipt: "bogus".into(),
            idempotency_key: key.to_string(),
            initiator: "agent".into(),
            target: ExecTarget::Mainnet,
        };
        execute(
            "uniswap-x-filler",
            cfg,
            lib,
            built,
            &core,
            wallet,
            operator,
            forks,
            receipts,
            store,
            audit,
            settings,
            None,
            false, // not a declared exit
            None,  // no policy classification
            mandates,
            "OPEN",
            &std::sync::Arc::new(tokio::sync::Mutex::new(())),
            &orbit_mcp::writes::send_gate::SendGate::at(
                tempfile::tempdir().unwrap().keep().join("send.lock"),
            ),
            &std::sync::Arc::new(orbit_mcp::orbit_hook::OrbitHook::default()),
            None,
            &Default::default(),
            None,  // request_digest
            false, // not a close
        )
        .await
    }

    // A live send also needs a recent agreeing check of the connection against
    // Orbit's references, bound to this network's configured connections and the
    // module checked (as the poller records it). Unbound, the gate would run the
    // check against live references, which a local anvil can't agree with.
    let endpoints = settings
        .rpc_urls
        .get(&cfg.chain)
        .map(|e| e.list())
        .unwrap_or_default();
    orbit_mcp::onboard::reference_rpc::record_outcome_bound(
        &settings.state_dir(),
        &cfg.chain,
        cfg.safe,
        Some(&orbit_mcp::onboard::reference_rpc::binding(
            &endpoints, cfg.module,
        )),
        chrono::Utc::now().timestamp(),
        &orbit_mcp::onboard::reference_rpc::SpotOutcome::Agreed,
    );

    let marker = settings
        .state_dir()
        .join("protection-established")
        .join(format!("{}.json", hex::encode("uniswap-x-filler")));
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(
        &marker,
        serde_json::json!({
            "chain_id": 1,
            "safe": cfg.safe,
            "module": cfg.module,
            "guardian": Address::repeat_byte(0x9a),
            "seen_live_unix": chrono::Utc::now().timestamp(),
        })
        .to_string(),
    )
    .unwrap();

    // 1. AUTHORIZED: past the gate → fails at the receipt check (bogus receipt).
    let ok = exec_mainnet(
        &settings, &mandates, &cfg, &lib, &built, &wallet, operator, &forks, &receipts, &store,
        &audit, "k1",
    )
    .await;
    assert!(
        matches!(ok, Err(Error::SimulationRequired)),
        "gate must ALLOW (reaching the receipt check) with a non-dev signer + active mandate + not paused; got {:?}",
        ok.err()
    );

    // 2. The mandate that governed above is gone: loading it left the "a mandate
    //    has governed" marker beside it, so the mainnet check answers the plain
    //    `mandate.removed` refusal rather than MainnetMandateRequired.
    assert!(
        orbit_mcp::policy::ever_governed::marker_beside(&mandate_path).exists(),
        "step 1 records that a mandate governed"
    );
    let mut no_mandate = settings.clone();
    no_mandate
        .machines
        .get_mut("uniswap-x-filler")
        .unwrap()
        .mandate_path = Some(dir.path().join("does-not-exist.toml"));
    let empty_mandates = MandateRegistry::new(&no_mandate);
    let r = exec_mainnet(
        &no_mandate,
        &empty_mandates,
        &cfg,
        &lib,
        &built,
        &wallet,
        operator,
        &forks,
        &receipts,
        &store,
        &audit,
        "k2",
    )
    .await;
    match r {
        Err(Error::PolicyDenied { ref rule, .. }) => assert_eq!(rule, "mandate.removed"),
        other => panic!("expected the mandate.removed refusal, got {:?}", other),
    }

    // 2b. An Orbit that never had limits (no mandate, no marker anywhere)
    //     still gets MainnetMandateRequired.
    let never_dir = tempfile::tempdir().unwrap();
    let mut never = settings.clone();
    never.state_dir = Some(never_dir.path().join("state"));
    never
        .machines
        .get_mut("uniswap-x-filler")
        .unwrap()
        .mandate_path = Some(never_dir.path().join("mandate.toml"));
    let never_mandates = MandateRegistry::new(&never);
    let r = exec_mainnet(
        &never,
        &never_mandates,
        &cfg,
        &lib,
        &built,
        &wallet,
        operator,
        &forks,
        &receipts,
        &store,
        &audit,
        "k2b",
    )
    .await;
    match r {
        Err(Error::MainnetMandateRequired(ref m)) => assert_eq!(m, "uniswap-x-filler"),
        other => panic!("expected MainnetMandateRequired, got {:?}", other),
    }

    // 3. Dev signer → MainnetDevSigner (even with the active mandate).
    let mut dev = settings.clone();
    dev.signer = SignerConfig::PrivateKey(orbit_mcp::settings::PrivateKeySignerConfig {
        env: "E2E_PK".into(),
    });
    let r = exec_mainnet(
        &dev, &mandates, &cfg, &lib, &built, &wallet, operator, &forks, &receipts, &store, &audit,
        "k3",
    )
    .await;
    assert!(
        matches!(r, Err(Error::MainnetDevSigner)),
        "got {:?}",
        r.err()
    );

    // 4. Paused via the runtime control → ExecutionPaused; resume re-enables
    //    with no restart (same store, override cleared → back to the gate).
    store
        .lock()
        .unwrap()
        .set_flag("execution_paused", "true")
        .unwrap();
    let r = exec_mainnet(
        &settings, &mandates, &cfg, &lib, &built, &wallet, operator, &forks, &receipts, &store,
        &audit, "k4",
    )
    .await;
    assert!(
        matches!(r, Err(Error::ExecutionPaused)),
        "got {:?}",
        r.err()
    );
    store
        .lock()
        .unwrap()
        .set_flag("execution_paused", "false")
        .unwrap();
    let r = exec_mainnet(
        &settings, &mandates, &cfg, &lib, &built, &wallet, operator, &forks, &receipts, &store,
        &audit, "k5",
    )
    .await;
    assert!(
        matches!(r, Err(Error::SimulationRequired)),
        "resume must re-authorize without a restart; got {:?}",
        r.err()
    );

    println!(
        "#54: mainnet authorized by mandate + non-dev signer, no flag; dev/no-mandate/paused each refuse distinctly"
    );
}

/// Automatic sim fallback (fork to next-best backend on an infrastructure
/// failure). A would-revert tx is never masked, while a transient fork-infra
/// failure falls back transparently, flagged. Issues read-only sims only, so it
/// isolates the fallback behavior from the state-dependent round-trip above.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn e2e_fork_sim_fallback() {
    if !e2e_accounts::configured(&[&SAFE, &MODULE]) {
        return;
    }
    let fork_rpc = std::env::var("ORBIT_E2E_RPC_MAINNET")
        .unwrap_or_else(|_| "https://ethereum-rpc.publicnode.com".to_string());
    let anvil = Anvil::new()
        .fork(&fork_rpc)
        .arg("--hardfork")
        .arg("osaka")
        .try_spawn()
        .expect("anvil spawn (foundry installed?)");
    let url = anvil.endpoint();
    println!("anvil fork at {}", url);

    unsafe { std::env::set_var("E2E_PK", ANVIL_KEY0) };
    let dir = tempfile::tempdir().unwrap();
    let settings = fork_settings(&url, dir.path());
    let cfg = &settings.machines["uniswap-x-filler"];
    let machine = "uniswap-x-filler";

    let safe: Address = SAFE.parse().unwrap();
    let module_addr: Address = MODULE.parse().unwrap();
    let operator: Address = ANVIL_ADDR0.parse().unwrap();
    let usdc: Address = USDC.parse().unwrap();

    let lib = InstructionLibrary::load(
        cfg.rootfile
            .as_ref()
            .expect("test fixture configures a rootfile"),
    )
    .await
    .expect("rootfile loads");
    let providers = Providers::from_settings(&settings)
        .await
        .expect("providers");
    let provider = providers.get("mainnet").expect("provider");
    let receipts = SimReceiptStore::new(settings.mcp.sim_receipt_ttl_blocks);
    let forks = ForkManager::new();

    // Authorize the operator + fund the Safe with 100 USDC so the deposit sim
    // can succeed on the working backend.
    let add_op = IMakinaXModule::addOperatorCall {
        newOperator: operator,
    }
    .abi_encode();
    impersonated_send(provider, safe, module_addr, add_op).await;
    give_usdc(provider, usdc, safe, U256::from(100_000_000u64)).await;

    let supply = CallSpec::ManagePosition {
        mgmt_action: "aavev3.add_collateral.USDC".into(),
        mgmt_params: [(
            "amount_to_deposit".to_string(),
            orbit_mcp::instructions::builder::ParamValue::Str("100000000".into()),
        )]
        .into_iter()
        .collect(),
        acct_action: None,
        acct_params: Default::default(),
    };
    let built = build_call(cfg, &lib, &supply).unwrap();

    // (a) CRUX: a would-revert tx is never masked. Deposit far more USDC than the
    //     Safe holds; the module reverts with a decoded reason, the failure is
    //     surfaced and no fallback occurs.
    let over_supply = CallSpec::ManagePosition {
        mgmt_action: "aavev3.add_collateral.USDC".into(),
        // 100M USDC (1e14 raw) — the Safe holds 100. transferFromSafe reverts.
        mgmt_params: [(
            "amount_to_deposit".to_string(),
            orbit_mcp::instructions::builder::ParamValue::Str("100000000000000".into()),
        )]
        .into_iter()
        .collect(),
        acct_action: None,
        acct_params: Default::default(),
    };
    let built_over = build_call(cfg, &lib, &over_supply).unwrap();
    let sim_rev = simulate(
        machine,
        cfg,
        &built_over,
        operator,
        SimBackend::Fork,
        &providers,
        &forks,
        &receipts,
        &settings,
        None,
        orbit_mcp::writes::ExecTarget::Dev,
    )
    .await
    .unwrap();
    assert!(
        !sim_rev.success,
        "over-deposit must revert on the fork (a would-revert tx)"
    );
    assert!(
        sim_rev.error.is_some(),
        "a failed sim must carry a decoded error"
    );
    assert!(
        sim_rev.sim_backend_fallback_from.is_none(),
        "a GENUINE revert must NEVER fall back to a lighter backend: {:?}",
        sim_rev.sim_backend_fallback_from
    );
    assert_eq!(
        sim_rev.backend, "fork",
        "genuine revert stays on the fork backend"
    );
    assert!(
        sim_rev.fidelity_note.is_none(),
        "no fallback ⇒ no fidelity note"
    );

    // (b) A fork INFRASTRUCTURE failure falls back transparently. Point the
    //     fork attach-endpoint (dev_rpc_urls) at a dead port so fork_sim's
    //     get_block_number fails immediately with an RPC error, while eth_call
    //     still reads the working anvil (rpc_urls). Default sim_fallback = true.
    let mut fb = fork_settings(&url, dir.path());
    fb.dev_rpc_urls
        .insert("mainnet".into(), "http://127.0.0.1:1".into());
    assert!(fb.fork.sim_fallback, "sim_fallback defaults on");
    let fb_forks = ForkManager::new();
    let sim_fb = simulate(
        machine,
        cfg,
        &built,
        operator,
        SimBackend::Fork,
        &providers,
        &fb_forks,
        &receipts,
        &fb,
        None,
        orbit_mcp::writes::ExecTarget::Dev,
    )
    .await
    .unwrap();
    assert!(
        sim_fb.success,
        "fallback eth_call sim should succeed: {:?}",
        sim_fb.error
    );
    assert_eq!(
        sim_fb.backend, "eth_call",
        "fell back to eth_call (no tenderly configured)"
    );
    assert_eq!(
        sim_fb.sim_backend_fallback_from.as_deref(),
        Some("fork"),
        "fallback provenance recorded"
    );
    assert!(
        sim_fb
            .fidelity_note
            .as_deref()
            .unwrap_or("")
            .contains("NO absolute balances"),
        "fallback must flag reduced fidelity: {:?}",
        sim_fb.fidelity_note
    );
    assert!(
        sim_fb.balance_diffs.is_empty(),
        "eth_call carries no Safe balance diffs"
    );
    assert!(
        sim_fb.sim_receipt.id.starts_with("sim_") && sim_fb.sim_receipt.id != "sim_failed",
        "a valid sim_receipt is issued on fallback"
    );
    assert_eq!(
        fb_forks.stats("mainnet").map(|s| s.fallbacks),
        Some(1),
        "the fallback is counted for health_check telemetry"
    );

    // (c) sim_fallback = false is strict fork-only: the same infra failure
    //     surfaces instead of being rescued.
    let mut strict = fb.clone();
    strict.fork.sim_fallback = false;
    let strict_forks = ForkManager::new();
    let sim_strict = simulate(
        machine,
        cfg,
        &built,
        operator,
        SimBackend::Fork,
        &providers,
        &strict_forks,
        &receipts,
        &strict,
        None,
        orbit_mcp::writes::ExecTarget::Dev,
    )
    .await;
    assert!(
        matches!(sim_strict, Err(Error::Rpc(_))),
        "strict fork-only surfaces the fork infra failure: {:?}",
        sim_strict.err()
    );

    println!(
        "#63: genuine revert never masked; fork infra failure falls back to eth_call (flagged); config-off surfaces"
    );
}

/// A read fails over from a dead endpoint to a live one, on infrastructure error
/// only. Uses a plain local anvil as the live endpoint (#2); endpoint #1 is a
/// dead TCP port. The provider is the same FallbackService-backed one Orbit
/// builds from an `[rpc_urls]` list.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns a local anvil; run with --ignored"]
async fn rpc_failover_uses_second_endpoint_when_first_is_dead() {
    use alloy::providers::Provider;
    let anvil = Anvil::new()
        .try_spawn()
        .expect("anvil spawn (foundry installed?)");
    let provider = orbit_mcp::chain::provider_from_endpoints(
        &["http://127.0.0.1:1".to_string(), anvil.endpoint()],
        "rpc_urls",
    )
    .expect("failover provider builds");
    // Endpoint #1 (dead) must not stop the read — it fails over to #2.
    let block = provider
        .get_block_number()
        .await
        .expect("read fails over to the live endpoint #2");
    // A second read confirms the transport keeps serving via #2.
    let _ = provider.get_chain_id().await.expect("chain id via #2");
    println!("#reliability §1 failover: read block {block} via endpoint #2 (endpoint #1 dead)");
}

/// The shared local-anvil fixture for the hooked-send e2e tests: a plain
/// anvil as the machine's chain, attached as its dev endpoint, a production
/// `Raw` value transfer to anvil account 1, and a REAL simulation receipt for
/// exactly that call (the key `execute` recomputes).
struct HookedSendFixture {
    anvil: alloy::node_bindings::AnvilInstance,
    dir: tempfile::TempDir,
    settings: Settings,
    cfg: orbit_mcp::settings::MachineConfig,
    lib: InstructionLibrary,
    built: orbit_mcp::writes::BuiltCall,
    store: Arc<Mutex<IndexerStore>>,
    receipts: SimReceiptStore,
    forks: ForkManager,
    audit: orbit_mcp::safety::AuditLog,
    wallet: alloy::network::EthereumWallet,
    operator: Address,
    mandates: orbit_mcp::policy::registry::MandateRegistry,
}

const HOOKED_MACHINE: &str = "uniswap-x-filler";

impl HookedSendFixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let anvil = Anvil::new()
            .try_spawn()
            .expect("anvil spawn (foundry installed?)");
        unsafe { std::env::set_var("E2E_PK", ANVIL_KEY0) };
        // `local_settings` attaches the anvil as `dev_rpc_urls.mainnet`, so the
        // Dev target resolves to it (no fork is spawned).
        let settings = local_settings(&anvil.endpoint(), dir.path());
        let lib = InstructionLibrary::load(
            settings.machines[HOOKED_MACHINE]
                .rootfile
                .as_ref()
                .expect("test fixture configures a rootfile"),
        )
        .await
        .unwrap();
        let cfg = settings.machines[HOOKED_MACHINE].clone();
        let built = build_call(
            &cfg,
            &lib,
            &CallSpec::Raw {
                to: format!("{:?}", anvil.addresses()[1]),
                data: "0x".into(),
                value: Some("1000".into()),
            },
        )
        .unwrap();
        let store = Arc::new(Mutex::new(
            IndexerStore::open(&dir.path().join("h.db")).unwrap(),
        ));
        let audit = orbit_mcp::safety::AuditLog::open(&dir.path().join("h.jsonl")).unwrap();
        let wallet = build_wallet(
            &orbit_mcp::settings::SignerConfig::PrivateKey(
                orbit_mcp::settings::PrivateKeySignerConfig {
                    env: "E2E_PK".into(),
                },
            ),
            true,
        )
        .await
        .unwrap()
        .unwrap();
        let mandates = orbit_mcp::policy::registry::MandateRegistry::new(&settings);
        Self {
            anvil,
            dir,
            settings,
            cfg,
            lib,
            built,
            store,
            receipts: SimReceiptStore::new(20),
            forks: ForkManager::new(),
            audit,
            wallet,
            operator: ANVIL_ADDR0.parse().unwrap(),
            mandates,
        }
    }

    fn provider(&self) -> impl Provider {
        alloy::providers::ProviderBuilder::new().connect_http(self.anvil.endpoint_url())
    }

    fn call_key(&self) -> alloy::primitives::B256 {
        makinax::ext::call_key("mainnet", HOOKED_MACHINE, self.operator, &self.built)
    }

    /// A real receipt for exactly this call, at the current block.
    async fn issue_receipt(&self) -> String {
        let block = self.provider().get_block_number().await.unwrap();
        let id = self.receipts.issue(self.call_key(), block).id;
        // Issued directly, not through `simulate`: stamp its 40 s window
        // the way a simulation does.
        orbit_mcp::writes::receipt_window::stamp(&id, chrono::Utc::now().timestamp());
        id
    }

    async fn execute(
        &self,
        sim_receipt: String,
        key: &str,
        send_lock: &Arc<tokio::sync::Mutex<()>>,
        hook: &Arc<orbit_mcp::orbit_hook::OrbitHook>,
    ) -> Result<orbit_mcp::writes::ExecutionResult, Error> {
        let core = ExecuteArgsCore {
            sim_receipt,
            idempotency_key: key.to_string(),
            initiator: "agent".into(),
            target: ExecTarget::Dev,
        };
        execute(
            HOOKED_MACHINE,
            &self.cfg,
            &self.lib,
            &self.built,
            &core,
            &self.wallet,
            self.operator,
            &self.forks,
            &self.receipts,
            &self.store,
            &self.audit,
            &self.settings,
            None,
            false, // not a declared exit
            None,  // no policy classification
            &self.mandates,
            "OPEN",
            send_lock,
            &orbit_mcp::writes::send_gate::SendGate::at(self.dir.path().join("send.lock")),
            hook,
            None,
            &Default::default(),
            None,  // request_digest
            false, // not a close
        )
        .await
    }
}

/// `execute()` end to end through the hooked Executor, to a mined transaction on
/// a local anvil. Real receipt, real approval, real send under both guards. (That
/// the hook is on this path is proven by the refusal test below, not by the
/// outstanding count here.)
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns a local anvil; run with --ignored"]
async fn local_anvil_execute_mines_through_the_hooked_executor() {
    let f = HookedSendFixture::new().await;
    let p = f.provider();
    let to = f.anvil.addresses()[1];
    let before = p.get_balance(to).await.unwrap();
    let hook = Arc::new(orbit_mcp::orbit_hook::OrbitHook::default());
    let lock = Arc::new(tokio::sync::Mutex::new(()));

    let receipt = f.issue_receipt().await;
    let result = f
        .execute(receipt, "e2e-hooked-mined", &lock, &hook)
        .await
        .expect("execute must mine through the executor");

    assert_eq!(result.status, "success", "{result:?}");
    assert!(!result.duplicate);
    let tx_hash: alloy::primitives::B256 = result.tx_hash.as_deref().unwrap().parse().unwrap();
    let mined = p
        .get_transaction_receipt(tx_hash)
        .await
        .unwrap()
        .expect("the chain has the receipt");
    assert!(mined.status(), "mined successfully");
    assert_eq!(
        p.get_balance(to).await.unwrap() - before,
        U256::from(1000u64)
    );
    assert_eq!(p.get_transaction_count(f.operator).await.unwrap(), 1);

    // The ledgers: the execution row is `success` with the hash, and the
    // operations row (the one reconcile scans) carries the same hash. Its
    // terminal `executed` status is written by the pipeline above
    // `execute()` (`record_operation_outcome`), not by `execute()` itself.
    let store = f.store.lock().unwrap();
    let exec_row = store
        .get_execution("e2e-hooked-mined")
        .unwrap()
        .expect("execution row");
    assert_eq!(exec_row.status, "success");
    assert_eq!(exec_row.tx_hash, result.tx_hash);
    let op = store
        .get_operation("e2e-hooked-mined")
        .unwrap()
        .expect("operations row");
    assert_eq!(op.tx_hash, result.tx_hash);
    assert_eq!(op.status, orbit_mcp::reliability::status::PENDING);
    drop(store);

    // No admission is left outstanding. On its own this would also hold if
    // the hook were never consulted; the refusal test below is what proves
    // the hook is on the send path (a send without an admission is refused).
    assert_eq!(
        hook.outstanding(f.call_key()),
        0,
        "no admission left outstanding"
    );
    println!(
        "R33: execute() mined {tx_hash:?} through the hooked Executor; no admission left outstanding"
    );
}

/// Through `execute()` itself: the call's admission is taken by someone else
/// while the execution waits for the send lock, so its own send is refused by
/// the hook. Nothing reaches the chain, the operations row says `never_broadcast`,
/// and the audit log records the refusal. Plus the direct form: `send_prepared`
/// with a hook holding no approval for the key.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns a local anvil; run with --ignored"]
async fn local_anvil_a_send_without_an_admission_is_refused_and_never_broadcast() {
    use makinax::ext::{Executor, HookVerdict, PreSendHook, PreparedTx};

    let f = HookedSendFixture::new().await;
    let p = f.provider();
    let key = f.call_key();

    // Direct: a hook with no approval for the key refuses, nonce unchanged.
    let bare = Arc::new(orbit_mcp::orbit_hook::OrbitHook::default());
    let ex = Executor::new(bare.clone(), f.wallet.clone(), f.anvil.endpoint());
    let request = TransactionRequest::default()
        .with_from(f.operator)
        .with_kind(TxKind::Call(f.anvil.addresses()[1]))
        .with_value(U256::from(1000u64))
        .with_nonce(0);
    let e = ex
        .send_prepared(PreparedTx {
            chain: "mainnet".into(),
            request,
            call_key: Some(key),
        })
        .await
        .unwrap_err();
    assert!(
        matches!(e, makinax::ext::Error::HookRefused(ref r) if r == orbit_mcp::orbit_hook::NOT_APPROVED),
        "{e:?}"
    );
    assert_eq!(p.get_transaction_count(f.operator).await.unwrap(), 0);

    // Through execute(): hold the send lock so the execution parks after its
    // approval, steal that admission, then release the lock.
    let hook = Arc::new(orbit_mcp::orbit_hook::OrbitHook::default());
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    let held = lock.clone().lock_owned().await;
    let receipt = f.issue_receipt().await;
    let thief = async {
        while hook.outstanding(key) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let stolen = hook
            .before_send(&PreparedTx {
                chain: "mainnet".into(),
                request: Default::default(),
                call_key: Some(key),
            })
            .await;
        assert_eq!(stolen, HookVerdict::Allow, "the thief takes the admission");
        drop(held);
    };
    // Bounded: a missing approval must fail here, not hang CI while this test
    // holds the send lock.
    let (res, ()) = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        tokio::join!(
            f.execute(receipt, "e2e-hooked-refused", &lock, &hook),
            thief
        )
    })
    .await
    .expect(
        "timed out after 60s: execute() never approved the call (or never reached the send \
         lock), so the thief never saw an admission",
    );

    match res {
        Err(Error::PolicyDenied {
            ref rule,
            ref explanation,
            ..
        }) => {
            assert_eq!(rule, "pre_send_hook");
            assert!(explanation.contains("NOTHING WAS SENT."), "{explanation}");
        }
        other => panic!("expected the hook refusal, got {other:?}"),
    }
    assert_eq!(
        p.get_transaction_count(f.operator).await.unwrap(),
        0,
        "nothing was broadcast"
    );
    let op = f
        .store
        .lock()
        .unwrap()
        .get_operation("e2e-hooked-refused")
        .unwrap()
        .expect("operations row");
    assert_eq!(op.status, orbit_mcp::reliability::status::NEVER_BROADCAST);
    assert_eq!(op.reason_code.as_deref(), Some("send_refused_by_hook"));
    assert_eq!(op.tx_hash, None);
    assert!(
        f.store
            .lock()
            .unwrap()
            .get_execution("e2e-hooked-refused")
            .unwrap()
            .is_none(),
        "no execution row for a send that never happened"
    );
    let audit = std::fs::read_to_string(f.dir.path().join("h.jsonl")).unwrap();
    let last = audit.lines().last().expect("audit lines");
    assert!(
        last.contains("\"refused\"") && last.contains("pre_send_hook"),
        "the refusal is audited: {last}"
    );
    assert_eq!(hook.outstanding(key), 0);
    println!(
        "R32: a send with no admission is refused before signing; row never_broadcast, audited"
    );
}
