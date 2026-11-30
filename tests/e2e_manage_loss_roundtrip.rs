#![cfg(feature = "write")]
//! The manage-position loss check is on; normal costs and price moves never trip
//! it, and a real loss still does.
//!
//! The check compares a position's change in value with what the Safe paid in
//! or received. Its "before" value is the module's own valuation of the
//! position just before the transaction (`accountForPosition` at the previous
//! block), not the last value Orbit recorded, which carries every price move
//! since. These practice-fork tests run on the real deployed module with its own
//! loss limits set to 50 bps (the module's numbers, set by the Safe), the default
//! breaker settings, a positive NAV, and the token's price feed replaced by a
//! test feed so the price can move:
//!   - vault deposit + withdrawal and lending supply + withdrawal, with a
//!     −1.5% and a +1.5% price move between actions: every action (including
//!     the first deposit) is measured, none counts as bleeding, no trip;
//!   - a vault that keeps 0.4% of every deposit (a real in-transaction loss,
//!     under the module's own limit), after a +1.5% price rise: every loss is
//!     measured and the breaker trips.
//!
//! Test-only contracts: tests/fixtures/loss-check/*.sol (runtime bytecode in
//! the matching .runtime.hex, built with `forge build --use 0.8.24`).
//!
//! Run: cargo test --features write --test e2e_manage_loss_roundtrip -- --ignored --nocapture --test-threads 1
//! Env: ORBIT_E2E_RPC_BASE (default https://base.gateway.tenderly.co),
//!      ORBIT_E2E_RPC_MAINNET (default https://ethereum-rpc.publicnode.com),
//!      ORBIT_E2E_MAINNET_MODULE  the module under test (required; the tests skip without it)

use orbit_mcp::chain::ProvidersExt as _;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use alloy::{
    node_bindings::Anvil,
    primitives::{Address, U256},
    providers::Provider,
    sol_types::SolCall,
};
use orbit_mcp::{
    chain::{
        Providers,
        module::{IAggregatorV3, IERC20, IMakinaXModule, IOracleRegistry},
        signer::build_wallet,
    },
    indexer::{BleedObsRow, IndexerStore},
    instructions::{InstructionLibrary, builder::ParamValue},
    pipeline::{self, ExecOutcome, PipelineCtx},
    policy::{FileStaleness, MandateRegistry, StaticSeverity, bleed::CircuitBreaker},
    safety::AuditLog,
    settings::Settings,
    writes::{CallSpec, ExecTarget, ExecuteArgsCore, ForkManager, SimBackend, SimReceiptStore},
};

#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

const SAFE: &str = "0xe599729C2EF323B5758211ee4908CF384Eb18E44";
static MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_MODULE");
const ANVIL_KEY0: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
const ANVIL_ADDR0: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";
const MACHINE: &str = "roundtrip";

struct Fork {
    _anvil: alloy::node_bindings::AnvilInstance,
    _dir: tempfile::TempDir,
    ctx: PipelineCtx,
    indexer: Arc<Mutex<IndexerStore>>,
}

async fn fork(
    chain: &str,
    rpc_env: &str,
    rpc_default: &str,
    rootfile: &str,
    usdc: Address,
) -> Fork {
    let rpc = std::env::var(rpc_env).unwrap_or_else(|_| rpc_default.to_string());
    let anvil = Anvil::new()
        .fork(&rpc)
        .arg("--hardfork")
        .arg("osaka")
        .try_spawn()
        .expect("anvil");
    let url = anvil.endpoint();
    let head = alloy::providers::ProviderBuilder::new()
        .connect_http(url.parse().unwrap())
        .get_block_number()
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    unsafe { std::env::set_var("E2E_PK", ANVIL_KEY0) };

    // Production breaker defaults: no [circuit_breaker] section.
    let mandate_path = dir.path().join("mandate.toml");
    std::fs::write(
        &mandate_path,
        format!(
            r#"
[mandate]
version = 1
machine = "{MACHINE}"

[caps]
per_tx = "5000"
daily_deployment = "20000"

[cadence]
max_actions_per_hour = 20
max_actions_per_day = 40

[review]
mode = "veto_window"
above_per_tx = "4500"
above_daily = "19000"
"#
        ),
    )
    .unwrap();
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
{chain} = "{url}"

[dev_rpc_urls]
{chain} = "{url}"

[safes.{MACHINE}]
chain = "{chain}"
safe = "{SAFE}"
module = "{MODULE}"
rootfile = "local:{root}/tests/fixtures/{rootfile}"
default_context = true
mandate_path = "{mandate}"
deploy_block = {head}
"#,
        db = dir.path().join("e2e.db").display(),
        audit = dir.path().join("audit.jsonl").display(),
        token = dir.path().join("owner-token").display(),
        mandate = mandate_path.display(),
        root = env!("CARGO_MANIFEST_DIR"),
    );
    let mut settings: Settings = toml::from_str(&toml_cfg).unwrap();
    settings.state_dir = Some(dir.path().to_path_buf());
    let cfg = settings.machines[MACHINE].clone();
    let mut libraries = BTreeMap::new();
    libraries.insert(
        MACHINE.to_string(),
        InstructionLibrary::load(cfg.rootfile.as_ref().unwrap())
            .await
            .unwrap(),
    );
    let indexer = Arc::new(Mutex::new(
        IndexerStore::open(&dir.path().join("e2e.db")).unwrap(),
    ));
    let ctx = PipelineCtx {
        setup_cache: Arc::new(orbit_mcp::setup::cache::VerificationCache::new()),
        send_lock: Arc::new(tokio::sync::Mutex::new(())),
        send_gate: orbit_mcp::writes::send_gate::SendGate::at(dir.path().join("send.lock")),
        orbit_hook: Arc::new(orbit_mcp::orbit_hook::OrbitHook::default()),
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
        quotes: Arc::new(orbit_mcp::quotes::QuoteStore::new(settings.mcp.quote_ttl_s)),
        adapters: vec![],
        feed: orbit_mcp::feed::FeedCache::new(),
        provenance: Arc::default(),
    };

    // Owner actions on the Safe (impersonated): register the test operator,
    // enable the fixture module (not enabled on chain), and set the module's
    // own loss limits to 50 bps.
    let provider = ctx.providers.get(chain).unwrap();
    let safe: Address = SAFE.parse().unwrap();
    let module: Address = MODULE.parse().unwrap();
    let _: serde_json::Value = provider
        .raw_request("anvil_impersonateAccount".into(), (safe,))
        .await
        .unwrap();
    let _: serde_json::Value = provider
        .raw_request(
            "anvil_setBalance".into(),
            (safe, U256::from(10u64).pow(U256::from(19u64))),
        )
        .await
        .unwrap();
    let fifty = U256::from(50u64);
    for (to, input) in [
        (
            module,
            IMakinaXModule::addOperatorCall {
                newOperator: ANVIL_ADDR0.parse().unwrap(),
            }
            .abi_encode(),
        ),
        (
            safe,
            orbit_mcp::chain::module::ISafe::enableModuleCall { module }.abi_encode(),
        ),
        (
            module,
            IMakinaXModule::setMaxPositionIncreaseLossBpsCall {
                newMaxPositionIncreaseLossBps: fifty,
            }
            .abi_encode(),
        ),
        (
            module,
            IMakinaXModule::setMaxPositionDecreaseLossBpsCall {
                newMaxPositionDecreaseLossBps: fifty,
            }
            .abi_encode(),
        ),
    ] {
        let tx = alloy::rpc::types::TransactionRequest {
            from: Some(safe),
            to: Some(alloy::primitives::TxKind::Call(to)),
            input: input.into(),
            gas: Some(1_000_000),
            ..Default::default()
        };
        let pending = provider.send_transaction(tx).await.unwrap();
        assert!(pending.get_receipt().await.unwrap().status());
    }
    let m = IMakinaXModule::new(module, provider);
    assert_eq!(m.maxPositionIncreaseLossBps().call().await.unwrap(), fifty);
    assert_eq!(m.maxPositionDecreaseLossBps().call().await.unwrap(), fifty);

    // Funds before the first snapshot, so NAV is positive and the breaker's
    // cumulative arm is live.
    let _: serde_json::Value = provider
        .raw_request(
            "anvil_dealERC20".into(),
            (safe, usdc, U256::from(10_000_000_000u64)),
        )
        .await
        .expect("anvil_dealERC20");

    // A fresh fork pulls the valuation state lazily from upstream and the
    // first batched valuation can time out; retry until NAV is verified, so
    // the cumulative arm really has a denominator.
    let lib = ctx.lib(MACHINE).unwrap();
    let mut nav = serde_json::Value::Null;
    for _ in 0..5 {
        let doc = orbit_mcp::portfolio::refresh_snapshot(
            MACHINE,
            &cfg,
            lib,
            provider,
            ctx.operator,
            &indexer,
            60,
        )
        .await
        .unwrap();
        let doc = serde_json::to_value(&doc).unwrap();
        println!("NAV at setup: {} warnings: {}", doc["nav"], doc["warnings"]);
        nav = doc["nav"]["amount"].clone();
        if nav.as_str().is_some_and(|a| a.parse::<f64>().is_ok()) {
            break;
        }
    }
    let nav_usd: f64 = nav
        .as_str()
        .and_then(|a| a.parse().ok())
        .expect("NAV verified");
    assert!(nav_usd > 0.0, "positive NAV: {nav}");
    Fork {
        _anvil: anvil,
        _dir: dir,
        ctx,
        indexer,
    }
}

/// Replace `token`'s price feed with the test feed, answering the original
/// price; returns (feed, original answer) for [`set_price_bps`].
async fn install_test_feed(f: &Fork, chain: &str, token: Address) -> (Address, U256) {
    let provider = f.ctx.providers.get(chain).unwrap();
    let route = IOracleRegistry::new(MODULE.parse().unwrap(), provider)
        .getFeedRoute(token)
        .call()
        .await
        .unwrap();
    let feed = route.feed1;
    assert_ne!(
        feed,
        Address::ZERO,
        "the module prices {token} through a feed"
    );
    let agg = IAggregatorV3::new(feed, provider);
    let decimals = agg.decimals().call().await.unwrap();
    let answer: U256 = agg
        .latestRoundData()
        .call()
        .await
        .unwrap()
        .answer
        .into_raw();
    let code = include_str!("fixtures/loss-check/MockFeed.runtime.hex").trim();
    let _: serde_json::Value = provider
        .raw_request("anvil_setCode".into(), (feed, code))
        .await
        .unwrap();
    set_slot(
        f,
        chain,
        feed,
        "orbit.test.mock-feed.decimals",
        U256::from(decimals),
    )
    .await;
    set_slot(f, chain, feed, "orbit.test.mock-feed.answer", answer).await;
    (feed, answer)
}

async fn set_slot(f: &Fork, chain: &str, at: Address, name: &str, value: U256) {
    let provider = f.ctx.providers.get(chain).unwrap();
    let slot = alloy::primitives::keccak256(name.as_bytes());
    let _: serde_json::Value = provider
        .raw_request(
            "anvil_setStorageAt".into(),
            (at, slot, alloy::primitives::B256::from(value)),
        )
        .await
        .unwrap();
}

/// Move the test feed to `original × (10000 + bps) / 10000`.
async fn set_price_bps(f: &Fork, chain: &str, feed: (Address, U256), bps: i64) {
    let scaled = feed.1 * U256::from((10_000 + bps) as u64) / U256::from(10_000u64);
    set_slot(f, chain, feed.0, "orbit.test.mock-feed.answer", scaled).await;
}

/// Past the module's instruction cooldown, so each step is a fresh action.
async fn pass_cooldown(f: &Fork, chain: &str) {
    let provider = f.ctx.providers.get(chain).unwrap();
    let _: serde_json::Value = provider
        .raw_request("evm_increaseTime".into(), (120u64,))
        .await
        .unwrap();
    let _: serde_json::Value = provider.raw_request("evm_mine".into(), ()).await.unwrap();
}

fn manage(action: &str, param: &str, amount: U256) -> CallSpec {
    CallSpec::ManagePosition {
        mgmt_action: action.into(),
        mgmt_params: [(param.to_string(), ParamValue::Str(amount.to_string()))]
            .into_iter()
            .collect(),
        // Paired accounting by position id: the module values the position.
        acct_action: None,
        acct_params: Default::default(),
    }
}

async fn run(f: &Fork, chain: &str, call: &CallSpec, key: &str) {
    pass_cooldown(f, chain).await;
    let sim = pipeline::simulate_with_policy(
        &f.ctx,
        MACHINE,
        call,
        Some(SimBackend::Fork),
        ANVIL_ADDR0.parse().unwrap(),
        ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap_or_else(|e| panic!("{key}: simulate: {e}"));
    assert!(sim.success, "{key}: sim: {:?}", sim.error);
    let out = pipeline::execute_with_policy(
        &f.ctx,
        MACHINE,
        call,
        ExecuteArgsCore {
            sim_receipt: sim.sim_receipt.id.clone(),
            idempotency_key: key.into(),
            initiator: "agent".into(),
            target: ExecTarget::Dev,
        },
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap_or_else(|e| panic!("{key}: execute: {e}"));
    let ExecOutcome::Executed(r) = out else {
        panic!("{key}: unexpectedly pended")
    };
    assert_eq!(r.status, "success", "{key}: {r:?}");
    assert!(
        r.decoded_events
            .iter()
            .any(|e| e["event"] == "PositionManaged" && e["with_valuation"] == true),
        "{key}: the module valued the position: {:?}",
        r.decoded_events
    );
    // The simulation fallback agrees with the chain read: the module's own
    // `managePosition` return (`value` after, signed `change` vs before)
    // gives the same value before (within 0.01%; the vault accrues a little
    // between the simulation and the transaction).
    let e = sim.expected.as_ref().expect("managePosition return");
    let value: U256 = e.value.parse().unwrap();
    let sim_before = match e.change.strip_prefix('-') {
        Some(m) => value + m.parse::<U256>().unwrap(),
        None => value - e.change.parse::<U256>().unwrap(),
    };
    let tx = r.tx_hash.clone().unwrap();
    let obs = f
        .indexer
        .lock()
        .unwrap()
        .bleed_observations_since(MACHINE, 0)
        .unwrap();
    let o = obs.iter().find(|o| o.ref_id == tx).expect("observation");
    let detail: serde_json::Value = serde_json::from_str(&o.detail_json).unwrap();
    let chain_before: U256 = detail["value_prev"].as_str().unwrap().parse().unwrap();
    let diff = chain_before.abs_diff(sim_before);
    assert!(
        diff * U256::from(10_000u64) <= chain_before.max(U256::from(1u64))
            || diff < U256::from(10u64).pow(U256::from(13u64)),
        "{key}: simulation before {sim_before} vs chain before {chain_before}"
    );
}

fn observations(f: &Fork) -> Vec<BleedObsRow> {
    let obs = f
        .indexer
        .lock()
        .unwrap()
        .bleed_observations_since(MACHINE, 0)
        .unwrap();
    for o in &obs {
        println!(
            "observation {} kind={} loss={} allowed={} detail={}",
            o.ref_id, o.kind, o.realized_loss_raw, o.max_allowed_loss_raw, o.detail_json
        );
    }
    obs
}

fn is_bleeding(o: &BleedObsRow) -> bool {
    let loss: U256 = o.realized_loss_raw.parse().unwrap();
    let allowed: U256 = o.max_allowed_loss_raw.parse().unwrap();
    let threshold_bps = CircuitBreaker::default().bleed_threshold_bps();
    loss * U256::from(10_000u64) >= allowed * U256::from(threshold_bps)
}

/// Every action was measured against the value just before it, and none
/// counts as bleeding.
fn assert_normal_costs(obs: &[BleedObsRow], expected: usize) {
    assert_eq!(obs.len(), expected, "every action is measured: {obs:?}");
    for o in obs {
        let detail: serde_json::Value = serde_json::from_str(&o.detail_json).unwrap();
        assert_eq!(detail["baseline_source"], "chain_before_tx", "{o:?}");
        let allowed: U256 = o.max_allowed_loss_raw.parse().unwrap();
        assert!(!allowed.is_zero(), "allowance comes from the module: {o:?}");
        assert!(
            !is_bleeding(o),
            "a price move or normal cost must not count as bleeding: {o:?}"
        );
    }
}

async fn next_policy(f: &Fork, call: &CallSpec) -> serde_json::Value {
    pass_cooldown(f, f.ctx.settings.machines[MACHINE].chain.as_str()).await;
    match pipeline::simulate_with_policy(
        &f.ctx,
        MACHINE,
        call,
        Some(SimBackend::Fork),
        ANVIL_ADDR0.parse().unwrap(),
        ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    {
        Ok(sim) => sim.policy.clone().unwrap_or_default(),
        Err(orbit_mcp::Error::PolicyDenied {
            rule, explanation, ..
        }) => {
            serde_json::json!({ "verdict": "deny", "rule": rule, "explanation": explanation })
        }
        Err(e) => panic!("next simulate: {e}"),
    }
}

/// The real policy path still allows the next deposit, and nothing tripped.
async fn assert_next_allowed(f: &Fork, call: &CallSpec) {
    let policy = next_policy(f, call).await;
    assert_ne!(
        policy["verdict"], "deny",
        "policy after the round trip: {policy}"
    );
    let trip = f
        .indexer
        .lock()
        .unwrap()
        .latest_breaker_trip(MACHINE)
        .unwrap();
    assert!(trip.is_none(), "no breaker trip: {trip:?}");
}

const BASE_USDC: &str = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913";
const BASE_VAULT: &str = "0xbeeff7ae5e00aae3db302e4b0d8c883810a58100";
const USDC_1000: u64 = 1_000_000_000;

fn vault_deposit(amt: u64) -> CallSpec {
    manage(
        "morpho.deposit_vault.Steakhouse High Yield USDC",
        "amount_to_deposit",
        U256::from(amt),
    )
}

async fn base_fork() -> (Fork, (Address, U256)) {
    let usdc: Address = BASE_USDC.parse().unwrap();
    let f = fork(
        "base",
        "ORBIT_E2E_RPC_BASE",
        "https://base.gateway.tenderly.co",
        "base_rootfile.toml",
        usdc,
    )
    .await;
    let feed = install_test_feed(&f, "base", usdc).await;
    (f, feed)
}

/// Vault deposit + withdrawal (Morpho "Steakhouse High Yield USDC" on Base,
/// an ERC-4626 vault) with the price moving −1.5% and +1.5% between actions.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil Base fork; run with --ignored"]
async fn vault_round_trip_with_price_moves_never_trips() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    let (f, feed) = base_fork().await;
    let vault: Address = BASE_VAULT.parse().unwrap();

    run(&f, "base", &vault_deposit(USDC_1000), "vault-deposit-1").await;
    let known = f.indexer.lock().unwrap().list_positions(MACHINE).unwrap();
    assert_eq!(known.len(), 1, "the deposit is a known position: {known:?}");

    set_price_bps(&f, "base", feed, -150).await;
    run(&f, "base", &vault_deposit(USDC_1000), "vault-deposit-2").await;
    set_price_bps(&f, "base", feed, 150).await;
    let shares = IERC20::new(vault, f.ctx.providers.get("base").unwrap())
        .balanceOf(SAFE.parse().unwrap())
        .call()
        .await
        .unwrap();
    run(
        &f,
        "base",
        &manage(
            "morpho.redeem_vault.Steakhouse High Yield USDC",
            "shares_to_redeem",
            shares,
        ),
        "vault-withdraw-all",
    )
    .await;

    let obs = observations(&f);
    assert_normal_costs(&obs, 3);
    assert_eq!(
        obs.iter().map(|o| o.kind.as_str()).collect::<Vec<_>>(),
        ["increase", "increase", "decrease"],
        "the first deposit is measured too"
    );
    assert!(
        f.indexer
            .lock()
            .unwrap()
            .list_positions(MACHINE)
            .unwrap()
            .is_empty(),
        "a fully exited position is not listed"
    );
    assert_next_allowed(&f, &vault_deposit(USDC_1000)).await;
}

/// Lending supply (Aave v3 USDC on Ethereum) with the price moving −1.5% and
/// +1.5% between actions, then a partial withdrawal.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn lending_round_trip_with_price_moves_never_trips() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    let usdc: Address = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48"
        .parse()
        .unwrap();
    let f = fork(
        "mainnet",
        "ORBIT_E2E_RPC_MAINNET",
        "https://ethereum-rpc.publicnode.com",
        "mainnet-aave-20260708.toml",
        usdc,
    )
    .await;
    let feed = install_test_feed(&f, "mainnet", usdc).await;
    let supply = |amt: u64| {
        manage(
            "aavev3.add_collateral.USDC",
            "amount_to_deposit",
            U256::from(amt),
        )
    };
    run(&f, "mainnet", &supply(USDC_1000), "aave-supply-1").await;
    set_price_bps(&f, "mainnet", feed, -150).await;
    run(&f, "mainnet", &supply(USDC_1000), "aave-supply-2").await;
    set_price_bps(&f, "mainnet", feed, 150).await;
    run(
        &f,
        "mainnet",
        &manage(
            "aavev3.withdraw_collateral.USDC",
            "amount_collateral_to_withdraw",
            U256::from(USDC_1000),
        ),
        "aave-withdraw-part",
    )
    .await;

    let obs = observations(&f);
    assert_normal_costs(&obs, 3);
    assert_eq!(
        f.indexer
            .lock()
            .unwrap()
            .list_positions(MACHINE)
            .unwrap()
            .len(),
        1,
        "the remaining supply is a known position"
    );
    assert_next_allowed(&f, &supply(USDC_1000)).await;
}

/// A real loss is measured and trips the breaker, even after a price rise
/// that would hide it against a stale value. The vault is replaced by a test
/// vault that keeps 0.4% of every deposit — under the module's own 50 bps
/// limit, so the module lets it through, and at or above half that limit, so
/// the default breaker counts it as bleeding.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil Base fork; run with --ignored"]
async fn a_real_loss_is_measured_and_trips_after_a_price_rise() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    let (f, feed) = base_fork().await;
    let provider = f.ctx.providers.get("base").unwrap();
    let code = include_str!("fixtures/loss-check/LossyVault.runtime.hex").trim();
    let _: serde_json::Value = provider
        .raw_request(
            "anvil_setCode".into(),
            (BASE_VAULT.parse::<Address>().unwrap(), code),
        )
        .await
        .unwrap();

    run(&f, "base", &vault_deposit(USDC_1000), "lossy-1").await;
    set_price_bps(&f, "base", feed, 150).await;
    run(&f, "base", &vault_deposit(USDC_1000), "lossy-2").await;
    run(&f, "base", &vault_deposit(USDC_1000), "lossy-3").await;

    let obs = observations(&f);
    assert_eq!(obs.len(), 3, "every lossy deposit is measured: {obs:?}");
    for o in &obs {
        let loss: U256 = o.realized_loss_raw.parse().unwrap();
        let allowed: U256 = o.max_allowed_loss_raw.parse().unwrap();
        assert!(
            !loss.is_zero(),
            "the 0.4% kept by the vault is a loss: {o:?}"
        );
        assert!(loss <= allowed, "under the module's own limit: {o:?}");
        assert!(is_bleeding(o), "0.4% of a 0.5% limit is bleeding: {o:?}");
    }
    let policy = next_policy(&f, &vault_deposit(USDC_1000)).await;
    println!("policy after three lossy deposits: {policy}");
    let trip = f
        .indexer
        .lock()
        .unwrap()
        .latest_breaker_trip(MACHINE)
        .unwrap();
    assert!(trip.is_some(), "the breaker tripped: {policy}");
    assert_eq!(policy["verdict"], "deny", "{policy}");
}

/// Simulate + execute, returning the error instead of panicking.
async fn try_run(f: &Fork, chain: &str, call: &CallSpec, key: &str) -> Result<(), String> {
    pass_cooldown(f, chain).await;
    let sim = pipeline::simulate_with_policy(
        &f.ctx,
        MACHINE,
        call,
        Some(SimBackend::Fork),
        ANVIL_ADDR0.parse().unwrap(),
        ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .map_err(|e| format!("simulate: {e}"))?;
    if !sim.success {
        return Err(format!("sim: {:?}", sim.error));
    }
    let out = pipeline::execute_with_policy(
        &f.ctx,
        MACHINE,
        call,
        ExecuteArgsCore {
            sim_receipt: sim.sim_receipt.id.clone(),
            idempotency_key: key.into(),
            initiator: "agent".into(),
            target: ExecTarget::Dev,
        },
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .map_err(|e| format!("execute: {e}"))?;
    match out {
        ExecOutcome::Executed(r) if r.status == "success" => Ok(()),
        other => Err(format!("{other:?}")),
    }
}

async fn safe_sends(f: &Fork, chain: &str, input: Vec<u8>) {
    let provider = f.ctx.providers.get(chain).unwrap();
    let safe: Address = SAFE.parse().unwrap();
    let tx = alloy::rpc::types::TransactionRequest {
        from: Some(safe),
        to: Some(alloy::primitives::TxKind::Call(MODULE.parse().unwrap())),
        input: input.into(),
        gas: Some(1_000_000),
        ..Default::default()
    };
    let pending = provider.send_transaction(tx).await.unwrap();
    assert!(pending.get_receipt().await.unwrap().status());
}

/// A deposit whose valuation is not the managed position's own is never a silent
/// pass. (1) An accounting instruction for another position and (2) no
/// accounting at all are each either refused by the module or recorded
/// unmeasured, which holds further deposits into that position (never
/// withdrawals) until a checked withdrawal succeeds.
///
/// The refused-simulation path is deep in a debug build, so the body runs on a
/// thread with extra stack (4 MiB).
#[test]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
fn mismatched_or_missing_valuation_is_never_a_silent_pass() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(mismatched_or_missing_valuation())
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn mismatched_or_missing_valuation() {
    let usdc: Address = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48"
        .parse()
        .unwrap();
    let f = fork(
        "mainnet",
        "ORBIT_E2E_RPC_MAINNET",
        "https://ethereum-rpc.publicnode.com",
        "mainnet-aave-20260708.toml",
        usdc,
    )
    .await;
    let supply = |amt: u64| {
        manage(
            "aavev3.add_collateral.USDC",
            "amount_to_deposit",
            U256::from(amt),
        )
    };
    let withdraw = manage(
        "aavev3.withdraw_collateral.USDC",
        "amount_collateral_to_withdraw",
        U256::from(100_000_000u64),
    );
    run(&f, "mainnet", &supply(USDC_1000), "seed-supply").await;

    // (1) The USDC supply valued with the weETH position's accounting.
    let mismatched = CallSpec::ManagePosition {
        mgmt_action: "aavev3.add_collateral.USDC".into(),
        mgmt_params: [(
            "amount_to_deposit".to_string(),
            ParamValue::Str(USDC_1000.to_string()),
        )]
        .into_iter()
        .collect(),
        acct_action: Some("aavev3.account.weETH".into()),
        acct_params: Default::default(),
    };
    let outcome = try_run(&f, "mainnet", &mismatched, "mismatched").await;
    println!("mismatched accounting: {outcome:?}");
    let held_after_mismatch = outcome.is_ok();
    if held_after_mismatch {
        let obs = observations(&f);
        assert_eq!(obs.last().unwrap().kind, "unmeasured", "{obs:?}");
        let policy = next_policy(&f, &supply(USDC_1000)).await;
        assert_eq!(policy["verdict"], "deny", "{policy}");
        assert!(
            policy.to_string().contains("circuit_breaker.unmeasured"),
            "{policy}"
        );
        // Withdrawals stay open, and a checked one lifts the hold.
        run(&f, "mainnet", &withdraw, "release-1").await;
        assert_next_allowed(&f, &supply(USDC_1000)).await;
    }

    // (2) No accounting at all, as a hand-built call. The fixture module runs
    // in WALLED mode (accounting mandatory) first, then OPEN.
    let lib = f.ctx.lib(MACHINE).unwrap();
    let cfg = &f.ctx.settings.machines[MACHINE];
    let built = orbit_mcp::writes::build_call(cfg, lib, &supply(USDC_1000)).unwrap();
    let mut call = IMakinaXModule::managePositionCall::abi_decode(&built.data).unwrap();
    call.acct.commands.clear();
    call.acct.state.clear();
    call.acct.merkleProof.clear();
    let raw = CallSpec::Raw {
        to: MODULE.to_string(),
        data: alloy::primitives::hex::encode_prefixed(call.abi_encode()),
        value: None,
    };
    let walled = try_run(&f, "mainnet", &raw, "empty-walled").await;
    println!("empty accounting, WALLED: {walled:?}");
    assert!(
        walled.is_err(),
        "WALLED mode refuses a manage with no accounting"
    );

    safe_sends(
        &f,
        "mainnet",
        IMakinaXModule::setOperatingModeCall { newMode: 0 }.abi_encode(),
    )
    .await;
    let open = try_run(&f, "mainnet", &raw, "empty-open").await;
    println!("empty accounting, OPEN: {open:?}");
    if open.is_ok() {
        let obs = observations(&f);
        assert_eq!(obs.last().unwrap().kind, "unmeasured", "{obs:?}");
        let policy = next_policy(&f, &supply(USDC_1000)).await;
        assert_eq!(policy["verdict"], "deny", "{policy}");
        run(&f, "mainnet", &withdraw, "release-2").await;
        assert_next_allowed(&f, &supply(USDC_1000)).await;
    }
}

/// Simulate + execute and hand back the simulation and the result.
async fn run_keep(
    f: &Fork,
    chain: &str,
    call: &CallSpec,
    key: &str,
) -> (
    orbit_mcp::writes::SimulationResult,
    orbit_mcp::writes::ExecutionResult,
) {
    pass_cooldown(f, chain).await;
    let sim = pipeline::simulate_with_policy(
        &f.ctx,
        MACHINE,
        call,
        Some(SimBackend::Fork),
        ANVIL_ADDR0.parse().unwrap(),
        ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap_or_else(|e| panic!("{key}: simulate: {e}"));
    let out = pipeline::execute_with_policy(
        &f.ctx,
        MACHINE,
        call,
        ExecuteArgsCore {
            sim_receipt: sim.sim_receipt.id.clone(),
            idempotency_key: key.into(),
            initiator: "agent".into(),
            target: ExecTarget::Dev,
        },
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap_or_else(|e| panic!("{key}: execute: {e}"));
    let ExecOutcome::Executed(r) = out else {
        panic!("{key}: unexpectedly pended")
    };
    assert_eq!(r.status, "success", "{key}: {r:?}");
    (sim, r)
}

/// Forget the observation the execution recorded, so it can be recorded again
/// under different conditions.
fn forget(f: &Fork, tx: &str) {
    f.indexer
        .lock()
        .unwrap()
        .delete_bleed_observations_for_ref_on(MACHINE, tx)
        .unwrap();
}

fn observation_for(f: &Fork, tx: &str) -> BleedObsRow {
    observations(f)
        .into_iter()
        .find(|o| o.ref_id == tx)
        .expect("observation for the transaction")
}

/// A simulation with no flow evidence (the eth_call fallback when the fork
/// backend fails and no Tenderly is configured) must neither fake a loss on a
/// withdrawal nor hide one on a deposit. The Safe's flows come from the executed
/// transaction's receipt.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn a_simulation_without_flow_evidence_never_fakes_or_hides_a_loss() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    let usdc: Address = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48"
        .parse()
        .unwrap();
    let f = fork(
        "mainnet",
        "ORBIT_E2E_RPC_MAINNET",
        "https://ethereum-rpc.publicnode.com",
        "mainnet-aave-20260708.toml",
        usdc,
    )
    .await;
    let cfg = f.ctx.settings.machines[MACHINE].clone();
    let supply = manage(
        "aavev3.add_collateral.USDC",
        "amount_to_deposit",
        U256::from(USDC_1000),
    );
    let withdraw = manage(
        "aavev3.withdraw_collateral.USDC",
        "amount_collateral_to_withdraw",
        U256::from(USDC_1000),
    );
    run(&f, "mainnet", &supply, "seed").await;
    for (call, key, kind, flow) in [
        (&supply, "deposit", "increase", "outflow_priced"),
        (&withdraw, "withdrawal", "decrease", "inflow_priced"),
    ] {
        let (mut sim, r) = run_keep(&f, "mainnet", call, key).await;
        let tx = r.tx_hash.clone().unwrap();
        forget(&f, &tx);
        sim.balance_diffs.clear();
        sim.backend = "eth_call".into();
        sim.sim_backend_fallback_from = Some("fork".into());
        pipeline::breaker::record_observation(&f.ctx, MACHINE, &cfg, &r, &sim).await;
        let o = observation_for(&f, &tx);
        println!("{key} without sim flows: {o:?}");
        assert_eq!(o.kind, kind, "{o:?}");
        let detail: serde_json::Value = serde_json::from_str(&o.detail_json).unwrap();
        assert_eq!(detail["flows_source"], "receipt", "{o:?}");
        let priced: U256 = detail[flow].as_str().unwrap().parse().unwrap();
        // About $1,000 moved (USD reference, 18 decimals).
        assert!(
            priced > U256::from(990u64) * U256::from(10u64).pow(U256::from(18u64)),
            "the receipt's {flow} is counted: {o:?}"
        );
        assert!(!is_bleeding(&o), "no false loss: {o:?}");
    }
    assert_next_allowed(&f, &supply).await;
}

/// An action that could not be measured for a transient reason holds further
/// deposits into its position, and the hold lifts by itself once the check is
/// retried successfully before the next action.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn a_transient_hold_is_remeasured_and_lifted() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    let usdc: Address = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48"
        .parse()
        .unwrap();
    let f = fork(
        "mainnet",
        "ORBIT_E2E_RPC_MAINNET",
        "https://ethereum-rpc.publicnode.com",
        "mainnet-aave-20260708.toml",
        usdc,
    )
    .await;
    let cfg = f.ctx.settings.machines[MACHINE].clone();
    let supply = manage(
        "aavev3.add_collateral.USDC",
        "amount_to_deposit",
        U256::from(USDC_1000),
    );
    let (sim, r) = run_keep(&f, "mainnet", &supply, "transient").await;
    let tx = r.tx_hash.clone().unwrap();
    forget(&f, &tx);

    // The same recording with the RPC unreachable: nothing can be read.
    let mut down = f.ctx.settings.clone();
    down.rpc_urls.insert(
        "mainnet".into(),
        serde_json::from_value(serde_json::json!("http://127.0.0.1:1")).unwrap(),
    );
    down.dev_rpc_urls
        .insert("mainnet".into(), "http://127.0.0.1:1".into());
    let mut ctx_down = f.ctx.clone();
    ctx_down.providers = Providers::from_settings(&down).await.unwrap();
    pipeline::breaker::record_observation(&ctx_down, MACHINE, &cfg, &r, &sim).await;
    assert_eq!(observation_for(&f, &tx).kind, "unmeasured");
    let holds = pipeline::breaker::unmeasured_holds(&f.indexer, MACHINE).unwrap();
    assert_eq!(holds.len(), 1, "{holds:?}");
    assert!(!holds[0].owner_reset_only);

    // The RPC is back: the next check re-measures the held action and lifts
    // the hold without anyone doing anything.
    assert_next_allowed(&f, &supply).await;
    let o = observation_for(&f, &tx);
    println!("remeasured: {o:?}");
    assert_eq!(o.kind, "increase");
    assert!(o.detail_json.contains("\"remeasured\":true"), "{o:?}");
    assert!(
        pipeline::breaker::unmeasured_holds(&f.indexer, MACHINE)
            .unwrap()
            .is_empty()
    );
}

/// Turn an executed, measured action into a retryable hold, as an RPC outage
/// at recording time leaves it; `age_s` back-dates the hold.
async fn make_held(
    f: &Fork,
    sim: &orbit_mcp::writes::SimulationResult,
    r: &orbit_mcp::writes::ExecutionResult,
    age_s: i64,
) {
    let cfg = f.ctx.settings.machines[MACHINE].clone();
    let chain = cfg.chain.clone();
    let tx = r.tx_hash.clone().unwrap();
    forget(f, &tx);
    let mut down = f.ctx.settings.clone();
    down.rpc_urls.insert(
        chain.clone(),
        serde_json::from_value(serde_json::json!("http://127.0.0.1:1")).unwrap(),
    );
    down.dev_rpc_urls
        .insert(chain.clone(), "http://127.0.0.1:1".into());
    let mut ctx_down = f.ctx.clone();
    ctx_down.providers = Providers::from_settings(&down).await.unwrap();
    pipeline::breaker::record_observation(&ctx_down, MACHINE, &cfg, r, sim).await;
    let mut held = observation_for(f, &tx);
    assert_eq!(held.kind, "unmeasured", "{held:?}");
    if age_s > 0 {
        forget(f, &tx);
        held.ts_unix -= age_s;
        f.indexer
            .lock()
            .unwrap()
            .insert_bleed_observation(&held)
            .unwrap();
    }
}

/// A lossy action that stayed unmeasured past the detection window still counts
/// when it is finally measured (recorded at the time it is measured), so three
/// late-found real losses trip the breaker.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil Base fork; run with --ignored"]
async fn a_loss_found_late_still_counts_toward_a_trip() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    let (f, _feed) = base_fork().await;
    let provider = f.ctx.providers.get("base").unwrap();
    let code = include_str!("fixtures/loss-check/LossyVault.runtime.hex").trim();
    let _: serde_json::Value = provider
        .raw_request(
            "anvil_setCode".into(),
            (BASE_VAULT.parse::<Address>().unwrap(), code),
        )
        .await
        .unwrap();
    let mut done = vec![];
    for key in ["late-1", "late-2", "late-3"] {
        done.push(run_keep(&f, "base", &vault_deposit(USDC_1000), key).await);
    }
    // All three were unmeasured when they ran, an hour ago.
    for (sim, r) in &done {
        make_held(&f, sim, r, 3_600).await;
    }
    assert!(
        f.indexer
            .lock()
            .unwrap()
            .latest_breaker_trip(MACHINE)
            .unwrap()
            .is_none(),
        "nothing tripped yet"
    );
    let policy = next_policy(&f, &vault_deposit(USDC_1000)).await;
    println!("policy once the late losses are measured: {policy}");
    let obs = observations(&f);
    assert!(
        obs.iter().all(|o| o.kind == "increase"),
        "all re-measured: {obs:?}"
    );
    assert!(
        obs.iter().all(is_bleeding),
        "each a real 0.4% loss: {obs:?}"
    );
    assert!(
        f.indexer
            .lock()
            .unwrap()
            .latest_breaker_trip(MACHINE)
            .unwrap()
            .is_some(),
        "the late-found losses trip the breaker: {policy}"
    );
    assert_eq!(policy["verdict"], "deny", "{policy}");
}

/// A re-measurement prices the flows at the transaction's block. A +10% price
/// move between the action and its re-measurement must not appear as a loss.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn a_late_measurement_prices_at_the_transactions_block() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    let usdc: Address = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48"
        .parse()
        .unwrap();
    let f = fork(
        "mainnet",
        "ORBIT_E2E_RPC_MAINNET",
        "https://ethereum-rpc.publicnode.com",
        "mainnet-aave-20260708.toml",
        usdc,
    )
    .await;
    let feed = install_test_feed(&f, "mainnet", usdc).await;
    let supply = manage(
        "aavev3.add_collateral.USDC",
        "amount_to_deposit",
        U256::from(USDC_1000),
    );
    run(&f, "mainnet", &supply, "seed").await;
    let (sim, r) = run_keep(&f, "mainnet", &supply, "late-priced").await;
    make_held(&f, &sim, &r, 0).await;
    // Move on a block first: anvil's storage override edits the latest state,
    // which would otherwise be the transaction's own block.
    pass_cooldown(&f, "mainnet").await;
    set_price_bps(&f, "mainnet", feed, 1_000).await;
    assert_next_allowed(&f, &supply).await;
    let tx = r.tx_hash.clone().unwrap();
    let o = observation_for(&f, &tx);
    println!("re-measured after a +10% move: {o:?}");
    let detail: serde_json::Value = serde_json::from_str(&o.detail_json).unwrap();
    assert_eq!(detail["remeasured"], true);
    assert_eq!(detail["priced_at_block"], r.block.unwrap());
    assert!(!is_bleeding(&o), "no loss from a later price move: {o:?}");
}
