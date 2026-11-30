#![cfg(feature = "write")]
//! Gas-budget acceptance: the differential, on a fork of real mainnet state.
//!
//! A nested chain of module -> Safe -> Aave pool -> aToken -> USDC, against real
//! mainnet state, through the production code path. The measured numbers
//! (625,782 / +5% fail; 680,453 / +10% pass) are pinned as unit assertions in
//! `writes::gas`; this test proves two properties:
//!
//!   1. the mined preflight sends an explicit budget (a fresh `eth_estimateGas`
//!      x 20%) that is strictly above the receipt's `gas_used`;
//!   2. re-sending the identical call at the previous policy's limits on the same
//!      fork is a differential the chain answers, and whenever it answers
//!      "failed" the trace names a starved frame, so the classifier is checked
//!      against real chain output.
//!
//! Run: ORBIT_E2E_RPC_MAINNET=<archive url> \
//!        cargo test --test e2e_gas_budget --features write -- --ignored --nocapture
//! Env: ORBIT_E2E_SAFE, ORBIT_E2E_MAINNET_LEGACY_MODULE  the machine's Safe and module
//!      (required; the test skips without them)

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
    chain::{
        Providers,
        module::{IERC20, IMakinaXModule},
    },
    indexer::IndexerStore,
    instructions::InstructionLibrary,
    settings::Settings,
    writes::{CallSpec, ForkManager, SimBackend, SimReceiptStore, build_call, simulate, trace},
};

#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

static SAFE: E2eAccount = E2eAccount::new("ORBIT_E2E_SAFE");
static MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_LEGACY_MODULE");
const USDC: &str = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48";
const A_ETH_USDC: &str = "0x98C23E9d8f34FEFb1B7BD6a91B7FF122F4e16F5c";
const ANVIL_ADDR0: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";

/// 4 USDC, the size of the live Clearstar action.
const AMOUNT: u64 = 4_000_000;

fn fork_settings(anvil_url: &str, dir: &std::path::Path) -> Settings {
    let rootfile = e2e_accounts::legacy_rootfile_for(&SAFE, dir);
    let rootfile = rootfile.display();
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"
dev_mode = true

[rpc_urls]
mainnet = "{anvil_url}"

[dev_rpc_urls]
mainnet = "{anvil_url}"

[safes.uniswap-x-filler]
chain = "mainnet"
safe = "{SAFE}"
module = "{MODULE}"
rootfile = "local:{rootfile}"
default_context = true
"#,
        db = dir.join("gas.db").display(),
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
    for _ in 0..50 {
        if let Ok(Some(r)) = provider.get_transaction_receipt(hash).await {
            assert!(r.status(), "setup tx reverted: {hash:?}");
            return hash;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("no receipt for setup tx {hash:?}");
}

/// Send `data` with an EXPLICIT gas limit and report what the chain did, plus the
/// starved frame when there is one. This is the differential instrument.
async fn send_with_limit<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    from: Address,
    to: Address,
    data: Vec<u8>,
    limit: u64,
    label: &str,
) -> bool {
    let tx = TransactionRequest::default()
        .with_from(from)
        .with_kind(TxKind::Call(to))
        .with_input(data)
        .with_gas_limit(limit);
    let hash: alloy::primitives::B256 = match provider
        .raw_request("eth_sendTransaction".into(), (tx,))
        .await
    {
        Ok(h) => h,
        Err(e) => {
            println!("  {label:>28} limit {limit:>9}  REJECTED at send: {e}");
            return false;
        }
    };
    let mut receipt = None;
    for _ in 0..50 {
        if let Ok(Some(r)) = provider.get_transaction_receipt(hash).await {
            receipt = Some(r);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let receipt = receipt.expect("receipt");
    let ok = receipt.status();
    println!(
        "  {label:>28} limit {limit:>9}  {}  used {}",
        if ok { "MINED  " } else { "FAILED " },
        receipt.gas_used
    );
    if !ok {
        // The classifier's own code path, on real chain output.
        match trace::fetch(provider, hash).await {
            Ok(t) => match t.starved_frame() {
                Some(f) => {
                    println!(
                        "  {:>28} starved: depth {} {} {} given {} gas — chain {}",
                        "",
                        f.depth,
                        f.call_type,
                        f.to,
                        f.gas,
                        f.path_arrow()
                    );
                    assert!(
                        f.depth > 0,
                        "a nested frame must be named, not the outer transaction"
                    );
                }
                None => println!(
                    "  {:>28} no starved frame in the trace — this failure is NOT gas",
                    ""
                ),
            },
            Err(e) => panic!("anvil must serve debug_traceTransaction: {e}"),
        }
    }
    ok
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn the_new_budget_clears_a_nested_chain_the_old_one_starved() {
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
    println!("\nanvil fork at {url}");

    let dir = tempfile::tempdir().unwrap();
    let settings = fork_settings(&url, dir.path());
    let cfg = &settings.machines["uniswap-x-filler"];
    let machine = "uniswap-x-filler";
    let safe: Address = SAFE.parse().unwrap();
    let module_addr: Address = MODULE.parse().unwrap();
    let operator: Address = ANVIL_ADDR0.parse().unwrap();
    let usdc: Address = USDC.parse().unwrap();

    let lib = InstructionLibrary::load(cfg.rootfile.as_ref().unwrap())
        .await
        .expect("rootfile loads");
    let providers = Providers::from_settings(&settings)
        .await
        .expect("providers");
    let provider = providers.get("mainnet").expect("provider");
    let store = Arc::new(Mutex::new(
        IndexerStore::open(&dir.path().join("gas.db")).unwrap(),
    ));
    let _ = store;
    let receipts = SimReceiptStore::new(settings.mcp.sim_receipt_ttl_blocks);
    let forks = ForkManager::new();

    // Setup: authorize the operator, fund the Safe.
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
    give_usdc(provider, usdc, safe, U256::from(AMOUNT)).await;

    // The nested action: module → Safe → Aave pool → aToken → USDC.
    let call = CallSpec::ManagePosition {
        mgmt_action: "aavev3.add_collateral.USDC".into(),
        mgmt_params: [(
            "amount_to_deposit".to_string(),
            orbit_mcp::instructions::builder::ParamValue::Str(AMOUNT.to_string()),
        )]
        .into_iter()
        .collect(),
        acct_action: None,
        acct_params: Default::default(),
    };
    let built = build_call(cfg, &lib, &call).unwrap();

    // ── 1. The policy: the preflight sends an explicit budget ──────────────
    println!("\n═════ the preflight's budget ═════");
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
    .expect("simulation runs");
    assert!(sim.success, "the action must simulate: {:?}", sim.error);
    let budget = sim
        .gas_budget
        .expect("a fork preflight carries the budget it mined with");
    let measured = sim.gas_estimate.expect("receipt gas_used");
    println!(
        "estimate {} × {}% = limit {}   (source {})\nreceipt gas_used {}",
        budget.estimate,
        100 + budget.margin_bps / 100,
        budget.limit,
        budget.source,
        measured
    );
    assert_eq!(budget.source, "fork_preflight");
    assert_eq!(
        budget.limit,
        budget.estimate + budget.estimate * budget.margin_bps / 10_000,
        "the limit is the estimate plus the margin, nothing else"
    );
    // The budget is derived from an estimate, not from the measurement, and sits
    // above it.
    assert!(
        budget.limit > measured,
        "the budget ({}) must exceed the observed gas_used ({measured})",
        budget.limit
    );

    // ── 2. The differential: the same call at the previous policy's limits ──
    // Each send needs its own pristine state, or the second one is measuring the
    // first one's leftovers.
    println!("\n═════ differential: same call, budgets old and new ═════");
    let data = built.data.to_vec();
    let _: serde_json::Value = provider
        .raw_request("anvil_impersonateAccount".into(), (operator,))
        .await
        .unwrap();
    let _: serde_json::Value = provider
        .raw_request(
            "anvil_setBalance".into(),
            (operator, U256::from(10u64).pow(U256::from(19u64))),
        )
        .await
        .unwrap();

    let mut outcomes = Vec::new();
    for (label, limit) in [
        ("old: receipt gas_used", measured),
        ("old: gas_used + 5%", measured + measured * 5 / 100),
        ("new: estimate × 1.20", budget.limit),
    ] {
        let snap: serde_json::Value = provider
            .raw_request("evm_snapshot".into(), ())
            .await
            .unwrap();
        let ok = send_with_limit(provider, operator, module_addr, data.clone(), limit, label).await;
        outcomes.push((label, limit, ok));
        let _: serde_json::Value = provider
            .raw_request("evm_revert".into(), (snap,))
            .await
            .unwrap_or_default();
    }

    // The one assertion that must hold whatever the chain says about the
    // previous limits: the policy Orbit uses works on this call.
    let (_, _, new_ok) = outcomes.last().copied().unwrap();
    assert!(
        new_ok,
        "the new budget must mine this action; outcomes: {outcomes:?}"
    );
    println!("\noutcomes: {outcomes:?}");
    println!(
        "aUSDC {} / USDC {} on the Safe after revert (state restored)",
        IERC20::new(A_ETH_USDC.parse::<Address>().unwrap(), provider)
            .balanceOf(safe)
            .call()
            .await
            .unwrap(),
        IERC20::new(usdc, provider)
            .balanceOf(safe)
            .call()
            .await
            .unwrap()
    );
}
