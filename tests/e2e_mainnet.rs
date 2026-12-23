//! Stage-1 E2E against the live mainnet uniswap-x-filler machine (read-only,
//! eth_call only; safe to run against production).
//!
//! Expected state: mode OPEN, paused/suspended false, cooldown 0, the root of
//! the fixture rootfile, accountingCurrency address(0) → oracle reference ccy,
//! one position = Aave v3 USDC supply (position_id 1) held as aEthUSDC.
//! Idle USDC/WETH = 0.
//!
//! The accrual test runs on an anvil fork of the live head, where the live
//! position may be too small to accrue a visible unit. The fork supplies
//! 1,000 USDC to Aave on the Safe's behalf, then two snapshots at least
//! 10 min of chain time apart must show a strict increase.
//!
//! Run:  cargo test --test e2e_mainnet -- --ignored --nocapture
//! Env:  ORBIT_E2E_RPC_MAINNET   (default: https://ethereum-rpc.publicnode.com)
//!       ORBIT_E2E_ACCRUAL_WAIT_S (default: 600; chain seconds between the
//!                                 snapshots on the fork, per spec ≥10 min)
//!       ORBIT_E2E_SAFE          the machine's Safe (required; the test skips without it)
//!       ORBIT_E2E_MAINNET_LEGACY_MODULE  its module (required; the test skips without it)
//!       ORBIT_E2E_MAINNET_LEGACY_MODULE_DEPLOY_BLOCK  the module's deploy block (optional;
//!           free RPCs reject the archive getCode that auto-discovery needs)
//!       ORBIT_E2E_MAINNET_MODULE  the Safe's current module (the canonical valuation test)

use orbit_mcp::chain::ProvidersExt as _;
use std::sync::Mutex;

use alloy::{
    node_bindings::Anvil,
    primitives::{Address, TxKind, U256},
    providers::Provider,
    rpc::types::TransactionRequest,
    sol_types::SolCall,
};
use orbit_mcp::{
    chain::{Providers, module::IERC20},
    indexer::IndexerStore,
    instructions::{ActionKind, InstructionLibrary},
    portfolio::{PortfolioDoc, refresh_snapshot},
    settings::Settings,
};

#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;
#[path = "support/fork_operator.rs"]
mod fork_operator;
use fork_operator::{FORK_OPERATOR, register_fork_operator};

static SAFE: E2eAccount = E2eAccount::new("ORBIT_E2E_SAFE");
static MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_LEGACY_MODULE");
/// The module `mainnet-aave-20260708.toml` was composed for: it has Aave accounting
/// instructions and a USDC price route, which the legacy module does not.
static ACCOUNTING_MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_MODULE");
/// The USDC supply position in that rootfile.
const AAVE_USDC_POSITION: &str = "190354774460700706313461980309120708444";
const A_ETH_USDC: &str = "0x98C23E9d8f34FEFb1B7BD6a91B7FF122F4e16F5c";
const USDC: &str = "0xA0b86991c6218b36c1d19d4a2e9eB0cE3606eB48";
const AAVE_V3_POOL: &str = "0x87870Bca3F3fD6335C3F4ce8392D69350B4fA4E2";
/// USDC (FiatToken v2.2) keeps `balanceAndBlacklistStates` at slot 9.
const USDC_BALANCE_SLOT: u64 = 9;
/// 1,000 USDC, supplied on the fork so accrual shows within 10 minutes.
const FORK_SUPPLY: u64 = 1_000_000_000;

fn mainnet_rpc() -> String {
    std::env::var("ORBIT_E2E_RPC_MAINNET")
        .unwrap_or_else(|_| "https://ethereum-rpc.publicnode.com".to_string())
}

fn fixture_settings(db_path: &std::path::Path) -> Settings {
    fixture_settings_at(db_path, &mainnet_rpc())
}

fn fixture_settings_at(db_path: &std::path::Path, rpc: &str) -> Settings {
    let rootfile = e2e_accounts::legacy_rootfile_for(
        &SAFE,
        db_path.parent().expect("the database path has a directory"),
    );
    let rootfile = rootfile.display();
    let deploy_block = std::env::var("ORBIT_E2E_MAINNET_LEGACY_MODULE_DEPLOY_BLOCK")
        .ok()
        .filter(|b| !b.trim().is_empty())
        .map(|b| format!("deploy_block = {}", b.trim()))
        .unwrap_or_default();
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"

[rpc_urls]
mainnet = "{rpc}"

[safes.uniswap-x-filler]
chain = "mainnet"
safe = "{SAFE}"
module = "{MODULE}"
rootfile = "local:{rootfile}"
default_context = true
{deploy_block}

[safes.uniswap-x-filler.tracked_positions.1]
token = "{A_ETH_USDC}"
label = "aavev3.supply.USDC"
"#,
        db = db_path.display(),
    );
    toml::from_str(&toml).expect("fixture settings parse")
}

alloy::sol! {
    function approve(address spender, uint256 amount) external returns (bool);
    function supply(address asset, uint256 amount, address onBehalfOf, uint16 referralCode) external;
}

/// Send as `from` on the fork and require a successful receipt.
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
            (from, U256::from(10u64).pow(U256::from(18u64))),
        )
        .await
        .expect("fund");
    let tx = TransactionRequest {
        from: Some(from),
        to: Some(TxKind::Call(to)),
        input: data.into(),
        gas: Some(1_000_000),
        ..Default::default()
    };
    let pending = provider.send_transaction(tx).await.expect("send");
    let receipt = pending.get_receipt().await.expect("receipt");
    assert!(receipt.status(), "impersonated tx reverted");
}

/// Supply [`FORK_SUPPLY`] USDC to Aave v3 on the Safe's behalf, from a
/// throwaway depositor (the Safe's idle USDC stays zero).
async fn supply_for_the_safe<P: Provider<alloy::network::Ethereum>>(provider: &P) {
    let depositor: Address = "0x00000000000000000000000000000000000c0ffe"
        .parse()
        .unwrap();
    let usdc: Address = USDC.parse().unwrap();
    let pool: Address = AAVE_V3_POOL.parse().unwrap();
    let amount = U256::from(FORK_SUPPLY);
    // mapping(address => uint256) at slot 9: keccak256(pad32(key) ++ pad32(9)).
    let mut preimage = [0u8; 64];
    preimage[12..32].copy_from_slice(depositor.as_slice());
    preimage[32..].copy_from_slice(&U256::from(USDC_BALANCE_SLOT).to_be_bytes::<32>());
    let slot = alloy::primitives::keccak256(preimage);
    let _: serde_json::Value = provider
        .raw_request(
            "anvil_setStorageAt".into(),
            (usdc, slot, alloy::primitives::B256::from(amount)),
        )
        .await
        .expect("set the depositor's USDC balance");
    impersonated_send(
        provider,
        depositor,
        usdc,
        approveCall {
            spender: pool,
            amount,
        }
        .abi_encode(),
    )
    .await;
    impersonated_send(
        provider,
        depositor,
        pool,
        supplyCall {
            asset: usdc,
            amount,
            onBehalfOf: SAFE.parse().unwrap(),
            referralCode: 0,
        }
        .abi_encode(),
    )
    .await;
}

/// The position's value equals the Safe's aEthUSDC balance at the doc's block.
async fn assert_value_is_the_chain_balance<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    doc: &PortfolioDoc,
    value: f64,
) {
    let raw = IERC20::new(A_ETH_USDC.parse().unwrap(), provider)
        .balanceOf(SAFE.parse().unwrap())
        .block(doc.block.into())
        .call()
        .await
        .expect("aEthUSDC balance at the doc's block");
    let chain: f64 = raw.to_string().parse::<f64>().unwrap() / 1e6;
    assert!(
        (value - chain).abs() < 1e-6,
        "doc value {value} differs from the chain balance {chain} at block {}",
        doc.block
    );
}

fn assert_ground_truth(doc: &PortfolioDoc, root: &str) -> f64 {
    // Guardrails — mode read as string, accounting is mode-agnostic.
    assert_eq!(doc.guardrails.operating_mode, "OPEN");
    assert!(!doc.guardrails.paused);
    assert!(!doc.guardrails.suspended);
    assert_eq!(doc.guardrails.instr_cooldown_s, Some(0));
    assert_eq!(doc.guardrails.root, root);
    assert!(
        doc.guardrails.root_matches_local_rootfile.is_true(),
        "local makinaX merkle root must match on-chain allowedInstrRoot"
    );

    // accountingCurrency = address(0) → oracle reference currency, never 0x0.
    assert_eq!(doc.nav.currency, "USD (oracle reference)");
    assert!(!doc.nav.currency.contains("0x0"));

    // One position: Aave v3 USDC supply, reported in aEthUSDC units (this
    // machine's oracle has no feed routes registered).
    assert_eq!(doc.positions.len(), 1, "positions: {:?}", doc.positions);
    let p = &doc.positions[0];
    assert_eq!(p.position_id, "1");
    assert_eq!(p.label, "aavev3.supply.USDC");
    assert_eq!(p.description, "Aave v3 USDC inventory");
    assert_eq!(p.unit.as_deref(), Some("aEthUSDC"));
    assert!(!p.is_debt);
    let value: f64 = p.value.parse().expect("numeric position value");
    // The fork's supply plus the live remainder; only accrues upward.
    assert!(value >= FORK_SUPPLY as f64 / 1e6, "value = {}", value);

    // Ground truth pins idle USDC and WETH at zero (zero balances are dropped
    // from the doc). The Safe MAY hold xstock dust — that is real and reported.
    assert!(
        doc.idle_balances
            .iter()
            .all(|b| b.token != "USDC" && b.token != "WETH"),
        "idle: {:?}",
        doc.idle_balances
    );

    // Compact doc budget still holds on a real machine.
    let json = serde_json::to_string(doc).unwrap();
    assert!(json.len() <= 4096, "doc is {} bytes", json.len());

    value
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil fork of the mainnet head; run with --ignored"]
async fn live_machine_ground_truth_and_accrual() {
    if !e2e_accounts::configured(&[&SAFE, &MODULE]) {
        return;
    }
    let anvil = Anvil::new()
        .fork(mainnet_rpc())
        .arg("--hardfork")
        .arg("osaka")
        .try_spawn()
        .expect("anvil spawn (foundry installed?)");
    let dir = tempfile::tempdir().unwrap();
    let settings = fixture_settings_at(&dir.path().join("e2e.db"), &anvil.endpoint());
    let cfg = &settings.machines["uniswap-x-filler"];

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
    let provider = providers.get("mainnet").expect("mainnet provider");
    let store = Mutex::new(IndexerStore::open(&dir.path().join("e2e.db")).unwrap());

    supply_for_the_safe(provider).await;

    let doc1 = refresh_snapshot("uniswap-x-filler", cfg, &lib, provider, None, &store, 60)
        .await
        .expect("first snapshot");
    println!(
        "snapshot 1: {}",
        serde_json::to_string_pretty(&doc1).unwrap()
    );
    let root = format!("{:?}", lib.root());
    let v1 = assert_ground_truth(&doc1, &root);
    assert_value_is_the_chain_balance(provider, &doc1, v1).await;

    // Liveness: aEthUSDC accrues interest continuously; a second read after
    // the wait must be strictly larger (spec: ≥10 min apart, chain time).
    let wait_s: u64 = std::env::var("ORBIT_E2E_ACCRUAL_WAIT_S")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(600);
    println!("advancing the fork {}s for interest accrual…", wait_s);
    let _: serde_json::Value = provider
        .raw_request("evm_increaseTime".into(), (wait_s,))
        .await
        .expect("evm_increaseTime");
    let _: serde_json::Value = provider
        .raw_request("evm_mine".into(), ())
        .await
        .expect("evm_mine");

    let doc2 = refresh_snapshot("uniswap-x-filler", cfg, &lib, provider, None, &store, 60)
        .await
        .expect("second snapshot");
    let v2 = assert_ground_truth(&doc2, &root);
    assert_value_is_the_chain_balance(provider, &doc2, v2).await;
    println!("accrual: {} -> {} (+{})", v1, v2, v2 - v1);
    assert!(
        v2 > v1,
        "aEthUSDC must accrue between snapshots: {} -> {}",
        v1,
        v2
    );

    // Both snapshots landed in the ledger.
    let rows = store
        .lock()
        .unwrap()
        .snapshots_between("uniswap-x-filler", 0, i64::MAX)
        .unwrap();
    assert_eq!(rows.len(), 2);
}

/// Ledger backfill from the module's deploy block on the live machine. The
/// original Aave supply that created the 3,843 aEthUSDC position must appear
/// with initiator `external`, and a second sync must be a no-op (checkpointed
/// and idempotent).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "hits mainnet; run with --ignored"]
async fn e2e_event_backfill() {
    if !e2e_accounts::configured(&[&SAFE, &MODULE]) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let settings = fixture_settings(&dir.path().join("e2e.db"));
    let cfg = &settings.machines["uniswap-x-filler"];
    let providers = Providers::from_settings(&settings)
        .await
        .expect("providers");
    let provider = providers.get("mainnet").expect("mainnet provider");
    let store = Mutex::new(IndexerStore::open(&dir.path().join("e2e.db")).unwrap());

    // deploy_block is pinned in the fixture config (auto-discovery via
    // find_deploy_block needs an archive RPC; free endpoints 403 on old
    // getCode). sync_machine consumes cfg.deploy_block directly.
    assert_eq!(cfg.deploy_block, Some(25_238_678));

    let inserted = orbit_mcp::indexer::event_sync::sync_machine(
        provider,
        "uniswap-x-filler",
        cfg,
        &store,
        settings.mcp.event_chunk_size,
    )
    .await
    .expect("backfill");
    println!("backfill inserted {} events", inserted);
    assert!(
        inserted > 0,
        "expected historical events on the live machine"
    );

    let events = store
        .lock()
        .unwrap()
        .events_between("uniswap-x-filler", 0, u64::MAX, 10_000)
        .unwrap();
    let pm_external = events
        .iter()
        .filter(|e| e.kind == "PositionManaged" && e.initiator == "external")
        .count();
    println!(
        "events: {} total, {} PositionManaged external",
        events.len(),
        pm_external
    );
    assert!(
        pm_external >= 1,
        "the original Aave supply must appear as an external PositionManaged event"
    );

    // Checkpoint reached the head as of sync time. The paced backfill takes
    // minutes, so allow the chain-tip drift accumulated since it started
    // (~12s/block; 50 blocks ≈ 10 minutes of headroom).
    let head = provider.get_block_number().await.unwrap();
    let cp = store
        .lock()
        .unwrap()
        .checkpoint("uniswap-x-filler")
        .unwrap()
        .unwrap();
    assert!(
        cp >= head.saturating_sub(50),
        "checkpoint {} should be near head {}",
        cp,
        head
    );
    let second = orbit_mcp::indexer::event_sync::sync_machine(
        provider,
        "uniswap-x-filler",
        cfg,
        &store,
        settings.mcp.event_chunk_size,
    )
    .await
    .expect("second sync");
    assert_eq!(second, 0, "second sync must be idempotent");
}

/// Canonical valuation: a position whose rootfile has an accounting instruction is valued by it,
/// in accounting currency, even while a `tracked_positions` entry for the same position is
/// configured. On a fork, 1,000 USDC is supplied to Aave for the Safe, so the value is known.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil fork of the mainnet head; run with --ignored"]
async fn e2e_canonical_valuation() {
    if !e2e_accounts::configured(&[&SAFE, &ACCOUNTING_MODULE]) {
        return;
    }
    let anvil = Anvil::new()
        .fork(mainnet_rpc())
        .arg("--hardfork")
        .arg("osaka")
        .try_spawn()
        .expect("anvil spawn (foundry installed?)");
    let dir = tempfile::tempdir().unwrap();
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"

[rpc_urls]
mainnet = "{rpc}"

[safes.canonical]
chain = "mainnet"
safe = "{SAFE}"
module = "{ACCOUNTING_MODULE}"
rootfile = "local:{root}/tests/fixtures/mainnet-aave-20260708.toml"
default_context = true

[safes.canonical.tracked_positions.{AAVE_USDC_POSITION}]
token = "{A_ETH_USDC}"
label = "aavev3.supply.USDC"
"#,
        db = dir.path().join("e2e.db").display(),
        rpc = anvil.endpoint(),
        root = env!("CARGO_MANIFEST_DIR"),
    );
    let settings: Settings = toml::from_str(&toml).expect("fixture settings parse");
    let cfg = &settings.machines["canonical"];

    let lib = InstructionLibrary::load(
        cfg.rootfile
            .as_ref()
            .expect("test fixture configures a rootfile"),
    )
    .await
    .expect("rootfile loads");
    assert!(
        lib.iter().any(|a| a.kind == ActionKind::Accounting),
        "the fixture must have ACCOUNTING instructions, or this test proves nothing"
    );

    let providers = Providers::from_settings(&settings)
        .await
        .expect("providers");
    let provider = providers.get("mainnet").expect("mainnet provider");
    let store = Mutex::new(IndexerStore::open(&dir.path().join("e2e.db")).unwrap());

    register_fork_operator(provider, ACCOUNTING_MODULE.parse().unwrap()).await;
    supply_for_the_safe(provider).await;

    let doc = refresh_snapshot(
        "canonical",
        cfg,
        &lib,
        provider,
        Some(FORK_OPERATOR),
        &store,
        60,
    )
    .await
    .expect("snapshot");
    println!("{}", serde_json::to_string_pretty(&doc).unwrap());

    // The Aave position must be valued via the canonical path — NOT the
    // receipt-token fallback, even though tracked_positions names it too.
    let p = doc
        .positions
        .iter()
        .find(|p| p.position_id == AAVE_USDC_POSITION)
        .expect("Aave position present");
    assert_eq!(p.valuation_source, "accounting_instruction");
    assert!(
        p.unit.is_none(),
        "canonical value must be in accounting currency"
    );
    assert!(
        doc.warnings.iter().any(|w| w.contains(&format!(
            "tracked_positions entry for position {AAVE_USDC_POSITION} ignored"
        ))),
        "config shadowing must be visible: {:?}",
        doc.warnings
    );

    // USDC≈USD sanity band: NAV within 0.5% of the Safe's aEthUSDC balance.
    // (Idle xstock balances stay excluded from NAV while unpriced, so the
    // Aave position dominates NAV.)
    let a_usdc = IERC20::new(A_ETH_USDC.parse().unwrap(), provider);
    let bal_raw = a_usdc
        .balanceOf(SAFE.parse().unwrap())
        .call()
        .await
        .unwrap();
    let bal: f64 = bal_raw.to_string().parse::<f64>().unwrap() / 1e6;
    let nav: f64 = doc.nav.amount.parse().expect("numeric NAV");
    let dev = (nav - bal).abs() / bal;
    assert!(
        dev <= 0.005,
        "NAV {} deviates {:.4}% from aEthUSDC balance {}",
        nav,
        dev * 100.0,
        bal
    );
}
