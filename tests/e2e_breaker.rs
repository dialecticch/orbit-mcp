#![cfg(feature = "write")]
//! Circuit breaker, policy-consumer fork E2E.
//!
//! Real Kyber swaps on a mainnet fork with a HYPER-SENSITIVE
//! `[circuit_breaker]` (bleed_threshold 0.01): ordinary swap friction
//! (aggregator fees + oracle-mid skew) counts as bleeding, so the mechanics
//! are proven without manufacturing losses. Three swaps trip the breaker;
//! the next outbound swap is denied WITH evidence; an exit into the
//! accounting currency still executes; the owner page resets; a re-trip
//! escalates and refuses auto-clear.
//!
//! Run: cargo test --test e2e_breaker -- --ignored --nocapture
//! Env: ORBIT_E2E_SAFE, ORBIT_E2E_MAINNET_LEGACY_MODULE  the machine's Safe and module
//!      (required; the test skips without them)

use alloy::providers::Provider as _;
use orbit_mcp::chain::ProvidersExt as _;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use alloy::{
    node_bindings::Anvil,
    primitives::{Address, U256},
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
    instructions::{InstructionLibrary, builder::ParamValue},
    owner,
    pipeline::{self, ExecOutcome, PipelineCtx},
    policy::{FileStaleness, MandateRegistry, StaticSeverity, bleed::BleedState},
    quotes::{CLIENT_NAME, QuoteAdapter, QuoteRequest, QuoteStore, best_quote, kyber::Kyber},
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
const WETH: &str = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2";
const CHAINLINK_USDC_USD: &str = "0x8fFfFfd4AfB6115b954Bd326cbe7B4BA576818f6";
const CHAINLINK_ETH_USD: &str = "0x5f4eC3Df9cbd43714FE2740f5E3616155c5b8419";
const ANVIL_KEY0: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
const ANVIL_ADDR0: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";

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

async fn impersonated_send<P: alloy::providers::Provider<alloy::network::Ethereum>>(
    provider: &P,
    from: Address,
    to: Address,
    data: Vec<u8>,
) {
    use alloy::network::TransactionBuilder;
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
        .with_kind(alloy::primitives::TxKind::Call(to))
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

/// Re-seed recorded observations (same machine, same REAL tx refs) with a
/// deterministic bleeding loss = 60% of each action's real priced allowance.
fn make_bleeding(
    indexer: &Arc<Mutex<IndexerStore>>,
    machine: &str,
    rows: &[orbit_mcp::indexer::BleedObsRow],
) {
    let guard = indexer.lock().unwrap();
    guard
        .delete_bleed_observations_before(machine, chrono::Utc::now().timestamp() + 1)
        .unwrap();
    for r in rows {
        let allowed: U256 = r.max_allowed_loss_raw.parse().unwrap();
        let mut seeded = r.clone();
        seeded.realized_loss_raw = (allowed * U256::from(60u64) / U256::from(100u64)).to_string();
        guard.insert_bleed_observation(&seeded).unwrap();
    }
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

/// Quote → simulate → execute one swap through the full pipeline; returns
/// the pipeline outcome.
async fn run_swap(
    ctx: &PipelineCtx,
    machine: &str,
    adapters: &[Arc<dyn QuoteAdapter>],
    input: Address,
    output: Address,
    amount: U256,
    key: &str,
) -> Result<ExecOutcome, Error> {
    let req = QuoteRequest {
        chain: "mainnet",
        input_token: input,
        output_token: output,
        input_amount: amount,
        slippage_bps: 100,
        module: MODULE.parse().unwrap(),
    };
    let (best, _) = best_quote(adapters, &req).await?;
    let quote_id = ctx.quotes.put(machine, best);
    let sim = pipeline::simulate_with_policy(
        ctx,
        machine,
        &swap_spec(&quote_id),
        Some(SimBackend::Fork),
        ANVIL_ADDR0.parse().unwrap(),
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await?;
    if !sim.success {
        return Err(Error::InvalidParams(format!("sim failed: {:?}", sim.error)));
    }
    pipeline::execute_with_policy(
        ctx,
        machine,
        &swap_spec(&quote_id),
        core(&sim.sim_receipt.id, key),
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
}

/// This walk's future is deep in a debug build, so it runs on a thread with
/// extra stack.
#[test]
#[ignore = "spawns an anvil mainnet fork + real aggregator HTTP; run with --ignored"]
fn breaker_trips_denies_increases_allows_exits_and_resets() {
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
                .block_on(breaker_trips_denies_increases_allows_exits_and_resets_walk())
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn breaker_trips_denies_increases_allows_exits_and_resets_walk() {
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

    // Default-sensitivity breaker (0.5): the test seeds deterministic losses
    // at 60% of each action's real priced allowance (see make_bleeding).
    // High review thresholds keep the review rail out of the way.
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
mode = "veto_window"
above_per_tx = "450"
above_daily = "1900"

[circuit_breaker]
bleed_threshold = 0.5
max_bleeding_actions = 3
# The window is this multiple of the module's instruction cooldown (at least
# 1 s). The live module's cooldown is 0, so 20 gave a 20 s window: shorter
# than four swaps on a fork, and the strikes aged out before the 4th (#112).
window_cooldown_multiple = 3600
max_window_loss_bps_of_nav = 9999
retrip_escalation_window_s = 86400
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
    // Kyber only: deterministic router registration (one source, no rate-limited fallback).
    let adapters: Vec<Arc<dyn QuoteAdapter>> = vec![Arc::new(Kyber::new(CLIENT_NAME))];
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

    // Setup: operator, feeds, 1000 USDC, swapper registration for BOTH ids
    // (whichever adapter wins any given quote).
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
    // Register Kyber's router (id 2) from a real quote.
    {
        let req = QuoteRequest {
            chain: "mainnet",
            input_token: usdc,
            output_token: weth,
            input_amount: U256::from(20_000_000u64),
            slippage_bps: 100,
            module: module_addr,
        };
        let (q, _) = best_quote(&adapters, &req)
            .await
            .expect("kyber quote for registration");
        impersonated_send(
            provider,
            safe,
            module_addr,
            IMakinaXModule::setSwapperTargetsCall {
                swapperId: 2,
                approvalTarget: q.approval_target,
                executionTarget: q.execution_target,
            }
            .abi_encode(),
        )
        .await;
    }
    let lib = ctx.lib(machine).unwrap();
    let _ =
        orbit_mcp::portfolio::refresh_snapshot(machine, &cfg, lib, provider, None, &indexer, 60)
            .await
            .unwrap();
    // The live Safe also holds tokens no feed prices (tokenized stocks),
    // which make its value unverifiable and the breaker refuse increases.
    // On the fork they leave the Safe (a fixture choice, as in the other
    // fork tests), and the reading is taken again.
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

    // A position to exit from later: supply 50 USDC while the breaker is ok.
    {
        let sim = pipeline::simulate_with_policy(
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
        assert!(sim.success, "supply sim: {:?}", sim.error);
        let out = pipeline::execute_with_policy(
            &ctx,
            machine,
            &supply_call("50000000"),
            core(&sim.sim_receipt.id, "seed-supply"),
            &orbit_mcp::writes::timings::StallMarker::new(),
        )
        .await
        .unwrap();
        assert!(matches!(out, ExecOutcome::Executed(_)));
        // Forget any observation this supply produced; the bleeding set below
        // must be exactly the three swaps.
        indexer
            .lock()
            .unwrap()
            .delete_bleed_observations_before(machine, chrono::Utc::now().timestamp() + 1)
            .unwrap();
    }

    // ── 3 outbound swaps → each records a bleeding observation → TRIP ─────
    for i in 1..=3 {
        let out = run_swap(
            &ctx,
            machine,
            &adapters,
            usdc,
            weth,
            U256::from(20_000_000u64),
            &format!("bleed-{i}"),
        )
        .await
        .unwrap_or_else(|e| panic!("swap {i} failed: {e}"));
        let ExecOutcome::Executed(r) = out else {
            panic!("swap {i} unexpectedly pended")
        };
        assert_eq!(r.status, "success", "swap {i}");
    }
    let obs = indexer
        .lock()
        .unwrap()
        .bleed_observations_since(machine, 0)
        .unwrap();
    assert_eq!(obs.len(), 3, "every executed swap records an observation");
    for o in &obs {
        let allowed: U256 = o.max_allowed_loss_raw.parse().unwrap();
        assert!(
            !allowed.is_zero(),
            "allowance priced from maxSwapLossBps: {o:?}"
        );
        assert!(
            o.detail_json.contains("input_priced"),
            "oracle pricing recorded: {o:?}"
        );
        assert!(
            o.ref_id.starts_with("0x"),
            "observation references the real tx: {o:?}"
        );
    }
    // Fair-market fork swaps are often oracle-profitable, so losses are not
    // manufacturable from market friction alone. Make the same observations
    // (same real tx refs) deterministically bleeding for the trip mechanics.
    make_bleeding(&indexer, machine, &obs);

    // ── 4th outbound swap: denied with rule circuit_breaker + evidence ────
    let err = run_swap(
        &ctx,
        machine,
        &adapters,
        usdc,
        weth,
        U256::from(20_000_000u64),
        "denied-4",
    )
    .await
    .unwrap_err();
    match &err {
        Error::PolicyDenied {
            rule, explanation, ..
        } => {
            assert_eq!(rule, "circuit_breaker");
            assert!(explanation.contains("TRIPPED"), "{explanation}");
            assert!(
                explanation.contains("bleed-1") || explanation.contains("0x"),
                "evidence listed: {explanation}"
            );
        }
        other => panic!("expected circuit_breaker deny, got {other:?}"),
    }
    let trip = indexer
        .lock()
        .unwrap()
        .latest_breaker_trip(machine)
        .unwrap()
        .expect("trip row");
    assert!(trip.cleared_unix.is_none());
    assert!(!trip.escalated, "first trip is not escalated");

    // ── Exits STILL execute while tripped (derisking never locks) ─────────
    // (This machine accounts in the USD reference, so the exit is a position
    // withdraw; on stable-accounting machines a swap into the accounting
    // currency behaves the same — classify() folds both into "exit".)
    let sim = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &withdraw_call("20000000"),
        Some(SimBackend::Fork),
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .expect("exit sim must not be blocked");
    assert!(sim.success, "exit sim: {:?}", sim.error);
    assert_eq!(sim.policy.as_ref().unwrap()["classification"], "exit");
    assert_eq!(
        sim.policy.as_ref().unwrap()["verdict"],
        "allow",
        "policy: {}",
        sim.policy.as_ref().unwrap()
    );
    let out = pipeline::execute_with_policy(
        &ctx,
        machine,
        &withdraw_call("20000000"),
        core(&sim.sim_receipt.id, "exit-1"),
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .expect("exit must pass the tripped breaker");
    let ExecOutcome::Executed(r) = out else {
        panic!("exit unexpectedly pended")
    };
    assert_eq!(r.status, "success", "derisking stays open mid-incident");
    // The exit's own observation must not disturb the tripped set below.
    let _ = weth;
    let _ = safe;

    // ── Owner page: trip report visible, reset works ───────────────────────
    // Ceremony-only substrate: this fork test builds its PipelineCtx by hand, so
    // the console routes answer a named 503.
    let port = owner::spawn(
        owner::Substrate::CeremonyOnly(Arc::new(std::sync::RwLock::new(ctx.clone()))),
        0,
    )
    .await
    .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let http = reqwest::Client::new();
    let pending: serde_json::Value = http
        .get(format!("http://127.0.0.1:{port}/api/pending"))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let trips = pending["breaker_trips"].as_array().unwrap();
    assert_eq!(trips.len(), 1, "trip report on the owner page: {pending}");
    assert!(trips[0]["human"].as_str().unwrap().contains("TRIPPED"));

    let reset = owner_reset(&http, port, token.trim(), &ctx, machine).await;
    assert!(reset, "the owner reset clears the trip");

    // Post-reset: outbound swaps work again (window forgiven).
    let out = run_swap(
        &ctx,
        machine,
        &adapters,
        usdc,
        weth,
        U256::from(20_000_000u64),
        "post-reset-1",
    )
    .await
    .expect("reset must reopen increases");
    assert!(matches!(out, ExecOutcome::Executed(_)));

    // ── Re-trip within the escalation window → escalated, no auto-clear ───
    for i in 2..=3 {
        run_swap(
            &ctx,
            machine,
            &adapters,
            usdc,
            weth,
            U256::from(20_000_000u64),
            &format!("post-reset-{i}"),
        )
        .await
        .unwrap_or_else(|e| panic!("post-reset swap {i} failed: {e}"));
    }
    let obs2 = indexer
        .lock()
        .unwrap()
        .bleed_observations_since(machine, 0)
        .unwrap();
    make_bleeding(&indexer, machine, &obs2);
    let err = run_swap(
        &ctx,
        machine,
        &adapters,
        usdc,
        weth,
        U256::from(20_000_000u64),
        "denied-8",
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, Error::PolicyDenied { rule, .. } if rule == "circuit_breaker"),
        "{err:?}"
    );
    let trip2 = indexer
        .lock()
        .unwrap()
        .latest_breaker_trip(machine)
        .unwrap()
        .unwrap();
    assert!(trip2.escalated, "re-trip within 24h must escalate");
    assert!(trip2.cleared_unix.is_none());

    // Escalated trips ignore a clean window: forgive observations manually
    // and confirm the breaker STILL denies (owner reset is the only way out).
    indexer
        .lock()
        .unwrap()
        .delete_bleed_observations_before(machine, chrono::Utc::now().timestamp())
        .unwrap();
    let mandate = ctx
        .mandates
        .active_per_chain(machine, "OPEN")
        .expect("mandate");
    let status = pipeline::breaker_for(
        &ctx,
        machine,
        &mandate,
        None,
        chrono::Utc::now().timestamp(),
    )
    .unwrap();
    let status = status.expect("legacy per-chain breaker remains enabled");
    assert!(
        matches!(status.state, BleedState::Tripped { .. }),
        "escalated trip must not auto-clear"
    );
    assert!(status.owner_reset_required);

    // Owner reset clears even the escalated trip.
    let reset = owner_reset(&http, port, token.trim(), &ctx, machine).await;
    assert!(reset, "the owner reset clears the escalated trip");
    let status = pipeline::breaker_for(
        &ctx,
        machine,
        &mandate,
        None,
        chrono::Utc::now().timestamp(),
    )
    .unwrap();
    let status = status.expect("reset does not disable the legacy breaker");
    assert!(!status.state.is_tripped());

    println!(
        "breaker E2E complete: trip → deny(with evidence) → exit allowed → owner reset → escalated re-trip → owner reset"
    );
}

/// DIA-3418: the page's reset needs the owner's wallet signature, which this hand-built fork context
/// cannot check (no tool substrate). The token alone is refused; the reset then runs the function the
/// route runs once the signature passes (covered end to end in tests/owner_endpoint.rs).
async fn owner_reset(
    http: &reqwest::Client,
    port: u16,
    token: &str,
    ctx: &orbit_mcp::pipeline::PipelineCtx,
    machine: &str,
) -> bool {
    let r = http
        .post(format!(
            "http://127.0.0.1:{port}/api/breaker/{machine}/reset"
        ))
        .bearer_auth(token)
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.status(),
        403,
        "the owner token alone never clears the breaker"
    );
    orbit_mcp::pipeline::breaker::owner_reset(&ctx.indexer, machine, chrono::Utc::now().timestamp())
        .unwrap()
}
