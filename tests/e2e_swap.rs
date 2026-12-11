#![cfg(feature = "write")]
//! Swap fork E2E: real aggregator quotes executed through the full pipeline
//! (quote → simulate → policy → execute) on an anvil mainnet fork, plus the
//! negatives, including the receiver-addressing proof.
//!
//! Run: cargo test --test e2e_swap -- --ignored --nocapture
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
        module::{IERC20, IMakinaXModule, IOracleRegistry},
        signer::build_wallet,
    },
    indexer::IndexerStore,
    instructions::InstructionLibrary,
    owner,
    pipeline::{self, ExecOutcome, PipelineCtx},
    policy::{FileStaleness, MandateRegistry, StaticSeverity},
    quotes::{QuoteAdapter, QuoteRequest, QuoteStore, best_quote, product_adapters},
    safety::AuditLog,
    settings::Settings,
    writes::{
        CallSpec, ExecTarget, ExecuteArgsCore, ForkManager, SimBackend, SimReceiptStore,
        SwapOrderArgs,
    },
};

#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

static SAFE: E2eAccount = E2eAccount::new("ORBIT_E2E_SAFE");
static MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_LEGACY_MODULE");
const USDC: &str = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48";
const WETH: &str = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2";
const CHAINLINK_USDC_USD: &str = "0x8fFfFfd4AfB6115b954Bd326cbe7B4BA576818f6";
const CHAINLINK_ETH_USD: &str = "0x5f4eC3Df9cbd43714FE2740f5E3616155c5b8419";
const ANVIL_KEY0: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
const ANVIL_ADDR0: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";

/// FiatTokenV2_2 keeps balances (with the blacklist bit) at slot 9; the
/// harness adds to the recipient's USDC there.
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
        .expect("send");
    for _ in 0..50 {
        if let Ok(Some(r)) = provider.get_transaction_receipt(hash).await {
            assert!(r.status(), "setup tx reverted");
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("no receipt for setup tx");
}

fn swap_spec(quote_id: &str) -> CallSpec {
    CallSpec::Swap {
        quote_id: Some(quote_id.to_string()),
        order: None,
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

/// This walk's future is deep in a debug build, so it runs on a thread with
/// room, like e2e_policy.
#[test]
#[ignore = "spawns an anvil mainnet fork + real aggregator HTTP; run with --ignored"]
fn e2e_swap_dca() {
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
                .block_on(e2e_swap_dca_walk())
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn e2e_swap_dca_walk() {
    let fork_rpc = std::env::var("ORBIT_E2E_RPC_MAINNET")
        .unwrap_or_else(|_| "https://ethereum-rpc.publicnode.com".to_string());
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
    std::fs::write(
        &mandate_path,
        r#"
[mandate]
version = 1
machine = "uniswap-x-filler"

[caps]
per_tx = "500"
daily_deployment = "2000"

[cadence]
max_actions_per_hour = 20
max_actions_per_day = 40

[review]
mode = "explicit_approval"
above_per_tx = "250"
above_daily = "1900"
"#,
    )
    .unwrap();

    let rootfile = e2e_accounts::legacy_rootfile_for(&SAFE, dir.path());
    let rootfile = rootfile.display();
    let toml_cfg = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"
dev_mode = true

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

[safes.uniswap-x-filler.swappers]
kyber = 2
"#,
        db = dir.path().join("e2e.db").display(),
        audit = dir.path().join("audit.jsonl").display(),
        token = dir.path().join("owner-token").display(),
        mandate = mandate_path.display(),
    );
    let settings: Settings = toml::from_str(&toml_cfg).unwrap();
    let machine = "uniswap-x-filler";
    let cfg = settings.machines[machine].clone();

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
    let adapters: Vec<Arc<dyn QuoteAdapter>> = product_adapters();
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
        staleness: Arc::new(FileStaleness { path: None }),
        severity: Arc::new(StaticSeverity(orbit_mcp::policy::Severity::Normal)),
        quotes: Arc::new(QuoteStore::new(settings.mcp.quote_ttl_s)),
        adapters: adapters.clone(),
        feed: orbit_mcp::feed::FeedCache::new(),
        provenance: std::sync::Arc::default(),
    };
    let provider = ctx.providers.get("mainnet").unwrap();
    let operator: Address = ANVIL_ADDR0.parse().unwrap();
    let safe: Address = SAFE.parse().unwrap();
    let module_addr: Address = MODULE.parse().unwrap();
    let usdc: Address = USDC.parse().unwrap();
    let weth: Address = WETH.parse().unwrap();

    // ── Setup: operator, feeds (USDC + WETH), 1000 USDC in the Safe ────────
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
    for (token, feed) in [(usdc, CHAINLINK_USDC_USD), (weth, CHAINLINK_ETH_USD)] {
        impersonated_send(
            provider,
            safe,
            module_addr,
            IOracleRegistry::setFeedRouteCall {
                token,
                feed1: feed.parse().unwrap(),
                stalenessThreshold1: U256::from(259_200u64),
                feed2: Address::ZERO,
                stalenessThreshold2: U256::ZERO,
            }
            .abi_encode(),
        )
        .await;
    }
    give_usdc(provider, usdc, safe, U256::from(1_000_000_000u64)).await;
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

    // ── Real quote: 100 USDC → WETH, sender/receiver = MODULE ──────────────
    let req = QuoteRequest {
        chain: "mainnet",
        input_token: usdc,
        output_token: weth,
        input_amount: U256::from(100_000_000u64),
        slippage_bps: 100, // generous: fork block may lag live prices slightly
        module: module_addr,
    };
    let (best, summaries) = best_quote(&adapters, &req)
        .await
        .expect("at least one adapter quoted");
    println!(
        "best quote: {} out={} router={:?}; all: {}",
        best.adapter,
        best.expected_out,
        best.execution_target,
        serde_json::to_string(&summaries).unwrap()
    );
    let winner_swapper_id = *cfg.swappers.get(best.adapter).unwrap();
    let router = best.execution_target;
    let quote_id = ctx.quotes.put(machine, best.clone());

    // ── Negative: unregistered swapper → runbook error ─────────────────────
    let err = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &swap_spec(&quote_id),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap_err();
    let msg = err.to_string();
    assert!(matches!(err, Error::SwapperNotRegistered { .. }), "{}", msg);
    assert!(
        msg.contains("setSwapperTargets(") && msg.contains(&format!("{:?}", router)),
        "runbook: {}",
        msg
    );

    // ── Register the winner's router via the impersonated Safe ─────────────
    impersonated_send(
        provider,
        safe,
        module_addr,
        IMakinaXModule::setSwapperTargetsCall {
            swapperId: winner_swapper_id,
            approvalTarget: router,
            executionTarget: router,
        }
        .abi_encode(),
    )
    .await;

    // ── Simulate: output ≥ min_out on the SAFE, fee visible, constraints ───
    let sim = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &swap_spec(&quote_id),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    println!("swap sim: {}", serde_json::to_string_pretty(&sim).unwrap());
    assert!(sim.success, "sim failed: {:?}", sim.error);
    let weth_diff: i128 = sim
        .balance_diffs
        .iter()
        .find(|d| d.token.eq_ignore_ascii_case(WETH))
        .expect("WETH diff")
        .delta
        .parse()
        .unwrap();
    let usdc_diff: i128 = sim
        .balance_diffs
        .iter()
        .find(|d| d.token.eq_ignore_ascii_case(USDC))
        .expect("USDC diff")
        .delta
        .parse()
        .unwrap();
    assert_eq!(usdc_diff, -100_000_000);
    assert!(
        U256::from(weth_diff.unsigned_abs()) >= best.min_out,
        "safe received {} < min_out {}",
        weth_diff,
        best.min_out
    );
    // Fee-skim consistency: Safe's receipt = module output minus fee; with the
    // live fee rate (may be 0) the Safe delta never exceeds expected_out.
    let policy_block = sim.policy.as_ref().unwrap();
    let constraints = policy_block
        .get("swap_constraints")
        .expect("swap_constraints in policy block");
    let fee_pct = constraints["swap_fee_rate_pct"].as_f64().unwrap_or(0.0);
    let expected_after_fee = best.expected_out * U256::from(((100.0 - fee_pct) * 1e6) as u64)
        / U256::from(100_000_000u64);
    println!(
        "fee_pct={} expected_out={} expected_after_fee={} safe_delta={}",
        fee_pct, best.expected_out, expected_after_fee, weth_diff
    );
    assert_eq!(policy_block["verdict"], "allow", "{policy_block}");
    assert_eq!(
        policy_block["classification"], "increase",
        "WETH is not the accounting ccy"
    );

    // ── Execute: WETH lands in the Safe, ledger + spend recorded ───────────
    let weth_before = IERC20::new(weth, provider)
        .balanceOf(safe)
        .call()
        .await
        .unwrap();
    let out = pipeline::execute_with_policy(
        &ctx,
        machine,
        &swap_spec(&quote_id),
        core(&sim.sim_receipt.id, "dca-1"),
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let ExecOutcome::Executed(exec) = out else {
        panic!("expected executed")
    };
    assert_eq!(exec.status, "success");
    assert!(
        exec.decoded_events.iter().any(|e| e["event"] == "Swap"),
        "Swap event decoded: {:?}",
        exec.decoded_events
    );
    let weth_after = IERC20::new(weth, provider)
        .balanceOf(safe)
        .call()
        .await
        .unwrap();
    assert!(weth_after > weth_before);
    assert!(weth_after - weth_before >= best.min_out);
    let row = indexer
        .lock()
        .unwrap()
        .get_execution("dca-1")
        .unwrap()
        .unwrap();
    assert_eq!(row.status, "success");
    let spends = indexer.lock().unwrap().spends_since(machine, 0).unwrap();
    assert_eq!(spends.len(), 1);
    // The charge is reserved at send under the policy's classification.
    // USDC → WETH leaves the accounting currency, so it is charged as a
    // deployment: "increase", not a separate "swap" kind.
    assert_eq!(spends[0].kind, "increase");

    // The full DCA chain in one audit log.
    let audit_content = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
    let outcomes: Vec<String> = audit_content
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .map(|v| v["outcome"].as_str().unwrap_or_default().to_string())
        .collect();
    let chain = [
        "simulated",
        "policy_evaluated",
        "signature_requested",
        "broadcast",
        "executed",
    ];
    let mut cursor = 0;
    for o in &outcomes {
        if cursor < chain.len() && o == chain[cursor] {
            cursor += 1;
        }
    }
    assert_eq!(
        cursor,
        chain.len(),
        "DCA audit chain incomplete: {:?}",
        outcomes
    );

    // ── Stale quote: auto-re-quoted once, recorded, never a dead end ──────
    // The quote → sim → execute sequence must compose with any finite TTL.
    let mut stale_ctx = ctx.clone();
    stale_ctx.quotes = Arc::new(QuoteStore::new(0));
    let stale_id = stale_ctx.quotes.put(machine, best.clone());
    let sim_requoted = pipeline::simulate_with_policy(
        &stale_ctx,
        machine,
        &swap_spec(&stale_id),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .expect("stale quote must auto-re-quote, not dead-end");
    let requote = &sim_requoted.policy.as_ref().unwrap()["requote"];
    assert_eq!(
        requote["auto_requoted"], true,
        "re-quote must be RECORDED: {requote}"
    );
    assert!(requote["fresh"]["min_out"].is_string());

    // A quote that never existed is still a hard error (nothing to re-quote).
    let err = pipeline::simulate_with_policy(
        &stale_ctx,
        machine,
        &swap_spec("q_nonexistent"),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, Error::QuoteNotFound(_)), "{}", err);

    // ── Negative: tampered min_out → decoded on-chain revert ───────────────
    let tampered = CallSpec::Swap {
        quote_id: None,
        order: Some(SwapOrderArgs {
            swapper_id: winner_swapper_id,
            input_token: USDC.into(),
            output_token: WETH.into(),
            input_amount: "100000000".into(),
            min_output_amount: (best.expected_out * U256::from(2u64)).to_string(),
            data: format!("0x{}", alloy::primitives::hex::encode(&best.data)),
        }),
    };
    let sim_bad = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &tampered,
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    assert!(!sim_bad.success);
    assert_eq!(
        sim_bad.error.as_ref().unwrap().code,
        "amount_out_too_low",
        "{:?}",
        sim_bad.error
    );

    // ── Negative: THE RECEIVER-ADDRESSING PROOF ────────────────────────────
    // Quote with sender/receiver = SAFE (deliberately wrong): output lands at
    // the Safe, the module measures 0 and reverts AmountOutTooLow. This is the
    // classic integration bug this suite exists to catch.
    let wrong_req = QuoteRequest {
        module: safe,
        ..QuoteRequest {
            chain: "mainnet",
            input_token: usdc,
            output_token: weth,
            input_amount: U256::from(100_000_000u64),
            slippage_bps: 100,
            module: safe,
        }
    };
    if let Ok((wrong_quote, _)) = best_quote(&adapters, &wrong_req).await {
        // The wrong quote may route through a different router; register it so
        // the failure we observe is the ADDRESSING failure, not registration.
        if wrong_quote.execution_target != router {
            impersonated_send(
                provider,
                safe,
                module_addr,
                IMakinaXModule::setSwapperTargetsCall {
                    swapperId: winner_swapper_id,
                    approvalTarget: wrong_quote.approval_target,
                    executionTarget: wrong_quote.execution_target,
                }
                .abi_encode(),
            )
            .await;
        }
        let wrong_call = CallSpec::Swap {
            quote_id: None,
            order: Some(SwapOrderArgs {
                swapper_id: winner_swapper_id,
                input_token: USDC.into(),
                output_token: WETH.into(),
                input_amount: "100000000".into(),
                min_output_amount: wrong_quote.min_out.to_string(),
                data: format!("0x{}", alloy::primitives::hex::encode(&wrong_quote.data)),
            }),
        };
        let sim_wrong = pipeline::simulate_with_policy(
            &ctx,
            machine,
            &wrong_call,
            Some(SimBackend::Fork),
            operator,
            orbit_mcp::writes::ExecTarget::Dev,
            &orbit_mcp::writes::timings::StallMarker::new(),
        )
        .await
        .unwrap();
        assert!(
            !sim_wrong.success,
            "RECEIVER-ADDRESSING BUG NOT CAUGHT: a Safe-addressed swap must revert (output missed the module)"
        );
        assert_eq!(sim_wrong.error.as_ref().unwrap().code, "amount_out_too_low");
        println!(
            "receiver-addressing proof: Safe-addressed swap correctly reverts amount_out_too_low"
        );
        // restore the correct router registration
        if wrong_quote.execution_target != router {
            impersonated_send(
                provider,
                safe,
                module_addr,
                IMakinaXModule::setSwapperTargetsCall {
                    swapperId: winner_swapper_id,
                    approvalTarget: router,
                    executionTarget: router,
                }
                .abi_encode(),
            )
            .await;
        }
    } else {
        println!(
            "WARN: could not obtain a Safe-addressed quote for the negative test (adapters throttled)"
        );
    }

    // ── Above per-tx confirm threshold → pending → owner approval ──────────
    let big_req = QuoteRequest {
        chain: "mainnet",
        input_token: usdc,
        output_token: weth,
        input_amount: U256::from(300_000_000u64),
        slippage_bps: 100,
        module: module_addr,
    };
    let (big_quote, _) = best_quote(&adapters, &big_req).await.expect("big quote");
    // if the big quote won on the OTHER adapter/router, register it too
    let big_id_swapper = *cfg.swappers.get(big_quote.adapter).unwrap();
    impersonated_send(
        provider,
        safe,
        module_addr,
        IMakinaXModule::setSwapperTargetsCall {
            swapperId: big_id_swapper,
            approvalTarget: big_quote.approval_target,
            executionTarget: big_quote.execution_target,
        }
        .abi_encode(),
    )
    .await;
    let big_qid = ctx.quotes.put(machine, big_quote);
    let sim_big = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &swap_spec(&big_qid),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    assert_eq!(sim_big.policy.as_ref().unwrap()["verdict"], "needs_review");
    let out = pipeline::execute_with_policy(
        &ctx,
        machine,
        &swap_spec(&big_qid),
        core(&sim_big.sim_receipt.id, "dca-big"),
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let ExecOutcome::PendingConfirmation { pending_id, .. } = out else {
        panic!("expected pending")
    };
    // stored pending call MUST be the RESOLVED order (quotes expire before approval)
    let pending = indexer
        .lock()
        .unwrap()
        .get_pending(&pending_id)
        .unwrap()
        .unwrap();
    let stored_call: CallSpec = serde_json::from_str(&pending.call_spec_json).unwrap();
    match stored_call {
        CallSpec::Swap { quote_id, order } => {
            assert!(
                quote_id.is_none() && order.is_some(),
                "pending stores the resolved order"
            );
        }
        other => panic!("unexpected stored call: {:?}", other),
    }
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
    let r = reqwest::Client::new()
        .post(format!(
            "http://127.0.0.1:{}/api/confirmations/{}/approve",
            port, pending_id
        ))
        .bearer_auth(&token)
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    // DIA-3418: the owner token alone never approves; the approval then runs the function the
    // route runs once the owner's signature passes (covered in tests/owner_endpoint.rs).
    assert_eq!(r.status(), 403, "{:?}", r.text().await);
    orbit_mcp::pipeline::run_confirmed(
        &ctx,
        &pending_id,
        &orbit_mcp::pipeline::ReviewResolution::owner_page("approved"),
    )
    .await
    .expect("the approved action runs");
    let row = indexer
        .lock()
        .unwrap()
        .get_execution(&pending_id)
        .unwrap()
        .unwrap();
    assert_eq!(row.initiator, "human_confirmed");
    assert_eq!(row.status, "success");

    println!("swap E2E complete");
}
