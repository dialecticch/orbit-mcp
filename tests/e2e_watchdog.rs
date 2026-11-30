#![cfg(feature = "write")]
//! Watchdog independence fork E2E.
//!
//! The test deliberately uses no PipelineCtx, no policy engine, no MCP surface and no operator key
//! in the watchdog's config. An impersonated operator bleeds the machine directly on the module,
//! and the real `orbit-watchdog` binary, holding only a guardian keystore, detects it from chain
//! events and pauses the module.
//!
//! Run: cargo test --test e2e_watchdog -- --ignored --nocapture
//! Env: ORBIT_E2E_SAFE, ORBIT_E2E_MAINNET_LEGACY_MODULE  the machine's Safe and module
//!      (required; the test skips without them)

use std::process::{Command, Stdio};

use alloy::{
    network::TransactionBuilder,
    node_bindings::Anvil,
    primitives::{Address, TxKind, U256},
    providers::{Provider, ProviderBuilder},
    signers::local::PrivateKeySigner,
    sol_types::SolCall,
};
use orbit_mcp::{
    chain::module::{IERC20, IMakinaXModule, IOracleRegistry},
    quotes::{CLIENT_NAME, QuoteAdapter, QuoteRequest, best_quote, kyber::Kyber},
};
use std::sync::Arc;

#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

static SAFE: E2eAccount = E2eAccount::new("ORBIT_E2E_SAFE");
static MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_LEGACY_MODULE");
const USDC: &str = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48";
const WETH: &str = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2";
const CHAINLINK_USDC_USD: &str = "0x8fFfFfd4AfB6115b954Bd326cbe7B4BA576818f6";
/// The (leaked) operator EOA driving the module directly.
const ANVIL_ADDR0: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";

/// FiatTokenV2_2 keeps balances (with the blacklist bit) at slot 9. The harness adds to the
/// recipient's USDC there instead of moving it from a whale.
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
    // An explicit gas limit, not anvil's estimate: the estimate is the minimum that succeeds against
    // the block it is taken on, and a route through pools whose gas depends on the block can run out
    // of gas when mined one second later. The swaps use well under 1M.
    let tx = alloy::rpc::types::TransactionRequest::default()
        .with_from(from)
        .with_kind(TxKind::Call(to))
        .with_input(data.clone())
        .with_gas_limit(3_000_000);
    let hash: alloy::primitives::B256 = provider
        .raw_request("eth_sendTransaction".into(), (tx,))
        .await
        .expect("send");
    for _ in 0..60 {
        if let Ok(Some(r)) = provider.get_transaction_receipt(hash).await {
            if !r.status() {
                // Replay on the parent block for the revert data, so a module guard is
                // distinguishable from running out of gas.
                let parent = r.block_number.unwrap_or(1).saturating_sub(1);
                let replay = alloy::rpc::types::TransactionRequest::default()
                    .with_from(from)
                    .with_kind(TxKind::Call(to))
                    .with_input(data.clone());
                let why = provider.call(replay).block(parent.into()).await;
                panic!(
                    "tx {hash:?} from {from:?} to {to:?} reverted (gas used {}); \
                     replay on block {parent}: {why:?}",
                    r.gas_used
                );
            }
            return hash;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("no receipt for setup tx");
}

/// How the bleeding is manufactured: the machine's WETH oracle feed is registered to the USDC/USD
/// feed, so the module values 1 WETH at ~$1 and fair-market Kyber swaps are catastrophically lossy
/// in the oracle's view, the only view the chain, Orbit and the watchdog have.
///
/// The operator calls `module.swap()` directly; nothing Orbit-side runs.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork + the watchdog binary; run with --ignored"]
async fn watchdog_pauses_the_module_independently() {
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
        .expect("anvil");
    let url = anvil.endpoint();
    let dir = tempfile::tempdir().unwrap();
    let provider = ProviderBuilder::new().connect_http(url.parse().unwrap());

    let safe: Address = SAFE.parse().unwrap();
    let module_addr: Address = MODULE.parse().unwrap();
    let usdc: Address = USDC.parse().unwrap();
    let weth: Address = WETH.parse().unwrap();
    let operator: Address = ANVIL_ADDR0.parse().unwrap();

    // ── Guardian key: a separate encrypted keystore. The watchdog refuses a raw private_key config
    //    (dev_mode=false), so this is the real path.
    let mut rng = rand::thread_rng();
    let (guardian_signer, _) = PrivateKeySigner::new_keystore(
        dir.path(),
        &mut rng,
        b"guardian-pass",
        Some("guardian.json"),
    )
    .expect("keystore");
    let guardian_addr = guardian_signer.address();
    let keystore_path = dir.path().join("guardian.json");

    // ── Machine setup (as the Safe): operator, feeds, funds, guardian.
    impersonated_send(
        &provider,
        safe,
        module_addr,
        IMakinaXModule::addOperatorCall {
            newOperator: operator,
        }
        .abi_encode(),
    )
    .await;
    // The WETH feed is deliberately the USDC/USD feed, so the module's oracle values 1 WETH at ~1 USD
    // and a fair-market swap is catastrophically lossy in the oracle's view: deterministic bleeding
    // without a malicious router.
    for (token, feed) in [(usdc, CHAINLINK_USDC_USD), (weth, CHAINLINK_USDC_USD)] {
        impersonated_send(
            &provider,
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
    give_usdc(&provider, usdc, safe, U256::from(3_000_000_000u64)).await;
    // The Safe registers the guardian, the only on-chain requirement for the watchdog to pause.
    impersonated_send(
        &provider,
        safe,
        module_addr,
        IMakinaXModule::addGuardianCall {
            newGuardian: guardian_addr,
        }
        .abi_encode(),
    )
    .await;
    // The guardian EOA pays gas for pause(), so it is funded.
    let _: serde_json::Value = provider
        .raw_request(
            "anvil_setBalance".into(),
            (guardian_addr, U256::from(10u64).pow(U256::from(18u64))),
        )
        .await
        .unwrap();
    let module = IMakinaXModule::new(module_addr, &provider);
    assert!(
        module.isGuardian(guardian_addr).call().await.unwrap(),
        "guardian registered"
    );
    assert!(!module.paused().call().await.unwrap(), "not paused yet");

    // ── Watchdog config: guardian keystore only, so no operator key material can be present.
    let wd_cfg = dir.path().join("watchdog.toml");
    std::fs::write(
        &wd_cfg,
        format!(
            r#"
state_dir = "{state_dir}"
poll_interval_s = 2
max_cycles = 30

[rpc_urls]
mainnet = "{url}"

[safes.victim]
chain = "mainnet"
module = "{MODULE}"
safe = "{SAFE}"

[guardian]
type = "keystore"
path = "{keystore}"
passphrase_env = "WD_PASS"

[circuit_breaker]
bleed_threshold = 0.5
max_bleeding_actions = 3
window_cooldown_multiple = 20
retrip_escalation_window_s = 86400
"#,
            keystore = keystore_path.display(),
            state_dir = dir.path().display(),
        ),
    )
    .unwrap();
    let cfg_text = std::fs::read_to_string(&wd_cfg).unwrap();
    assert!(
        !cfg_text.contains("[signer]"),
        "watchdog config must not carry Orbit's signer"
    );
    assert!(
        !cfg_text.contains("private_key"),
        "no raw key material in the watchdog config"
    );

    // ── Start the REAL binary. No Orbit, no MCP, no policy engine.
    let mut wd = Command::new(env!("CARGO_BIN_EXE_orbit-watchdog"))
        .args(["--config", wd_cfg.to_str().unwrap()])
        .env("WD_PASS", "guardian-pass")
        .env("RUST_LOG", "info")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn watchdog");
    // Let it anchor its cursor before the bleeding starts.
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;

    // ── The leaked-key scenario: the operator bleeds the machine directly on the module; each swap
    //    returns a fraction of the value, so realized loss is well above 50% of the allowed max loss.
    // Register Kyber's router under swapperId 0 from a REAL quote.
    let adapters: Vec<Arc<dyn QuoteAdapter>> = vec![Arc::new(Kyber::new(CLIENT_NAME))];
    let quote_req = |amount: U256| QuoteRequest {
        chain: "mainnet",
        input_token: usdc,
        output_token: weth,
        input_amount: amount,
        slippage_bps: 200,
        module: module_addr,
    };
    let (q0, _) = best_quote(&adapters, &quote_req(U256::from(100_000_000u64)))
        .await
        .expect("kyber quote");
    impersonated_send(
        &provider,
        safe,
        module_addr,
        IMakinaXModule::setSwapperTargetsCall {
            swapperId: 0,
            approvalTarget: q0.approval_target,
            executionTarget: q0.execution_target,
        }
        .abi_encode(),
    )
    .await;

    // Three operator-driven swaps STRAIGHT AT THE MODULE — no Orbit anywhere.
    for i in 0..3u64 {
        let amount = U256::from(100_000_000u64); // 100 USDC
        let (q, _) = best_quote(&adapters, &quote_req(amount))
            .await
            .expect("kyber quote");
        let order = IMakinaXModule::SwapOrder {
            swapperId: 0,
            data: q.data.clone(),
            inputToken: usdc,
            outputToken: weth,
            inputAmount: amount,
            minOutputAmount: U256::from(1u64),
        };
        let hash = impersonated_send(
            &provider,
            operator,
            module_addr,
            IMakinaXModule::swapCall { order }.abi_encode(),
        )
        .await;
        println!("bleeding swap {i}: {hash:?}");
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }

    // ── The watchdog — with no knowledge of Orbit — must pause the module.
    let mut paused = false;
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        if module.paused().call().await.unwrap_or(false) {
            paused = true;
            break;
        }
    }
    let _ = wd.kill();
    let _ = wd.wait();
    assert!(
        paused,
        "watchdog must pause the module after the bleeding sequence"
    );

    // Independence: the pause came from the guardian, and nothing Orbit-side
    // (no store, no policy engine, no MCP) participated.
    println!("watchdog paused the module independently (guardian {guardian_addr:?})");
}
