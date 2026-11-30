#![cfg(feature = "write")]
//! Fork E2E for the native `CallSpec::Bridge` path: the execute-time hard gate,
//! the sim-time settlement caveat, and the tracker's timeout reconciliation.
//! Modeled on `tests/e2e_verify_setup.rs` (same anvil/RPC/constants conventions,
//! `fork_settings` builder, `build_ctx` helper); integration test binaries
//! cannot share code, so the shared pieces are copied here.
//!
//! The live module reverts `getBridgeEncoder` for bridgeId 1 (see
//! `tests/e2e_verify_setup.rs` and `src/chain/module.rs`), so no real
//! cross-chain send can be forked end to end. What is pinned on a fork:
//!   1. the execute-time hard gate refuses a fully-typed `CallSpec::Bridge`
//!      call with `Error::SetupIncomplete` and sends nothing;
//!   2. `simulate_with_policy` on the same call carries the settlement
//!      caveat (and the same setup gaps) even though the sim itself reverts;
//!   3. the destination-event resolver (`bridges::resolve::poll_pending`)
//!      times out a synthetic pending bridge op stored against the fork's own
//!      settings/store, with no destination chain needed.
//!
//! Requires `anvil` on PATH and a mainnet RPC. Run each test individually,
//! since mainnet forking over a public RPC is slow:
//!   cargo test --test e2e_bridge <name> --features write -- --ignored --nocapture
//! Env: ORBIT_E2E_SAFE, ORBIT_E2E_MAINNET_LEGACY_MODULE  the machine's Safe and module
//!      (required; the test skips without them)

use orbit_mcp::chain::ProvidersExt as _;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use alloy::{node_bindings::Anvil, primitives::Address, providers::Provider};
use orbit_mcp::{
    bridges::{BridgeKind, BridgeState, PendingBridge, resolve::poll_pending},
    chain::{Providers, signer::build_wallet},
    error::Error,
    feed::FeedCache,
    indexer::{EventRow, IndexerStore, store::OperationRow},
    instructions::InstructionLibrary,
    pipeline::{self, PipelineCtx},
    policy::{FileStaleness, MandateRegistry, StaticSeverity},
    quotes::QuoteStore,
    reliability::status,
    safety::AuditLog,
    settings::Settings,
    writes::{
        BridgeOrderArgs, CallSpec, ExecTarget, ExecuteArgsCore, ForkManager, SimReceiptStore,
    },
};

#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

static SAFE: E2eAccount = E2eAccount::new("ORBIT_E2E_SAFE");
static MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_LEGACY_MODULE");
const WETH_MAINNET: &str = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2";
const WETH_BASE: &str = "0x4200000000000000000000000000000000000006";
/// anvil default account 0.
const ANVIL_KEY0: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
const ANVIL_ADDR0: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";

/// Fork settings, copied from `tests/e2e_verify_setup.rs`'s `fork_settings`: the
/// live `uniswap-x-filler` machine (same rootfile/Safe/module) extended with a
/// guardian address, a bridge intent (Across, bridgeId 1, mainnet WETH -> base
/// WETH), and a destination-chain placeholder machine on "base" with no
/// `[rpc_urls.base]` entry (the "no configured RPC for dest_chain" shape Test 3
/// relies on).
fn fork_settings(anvil_url: &str, dir: &std::path::Path) -> Settings {
    let rootfile = e2e_accounts::legacy_rootfile_for(&SAFE, dir);
    let rootfile = rootfile.display();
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
safe = "{SAFE}"
module = "{MODULE}"
rootfile = "local:{rootfile}"
default_context = true
guardian_address = "{ANVIL_ADDR0}"

[[safes.uniswap-x-filler.bridge_intents]]
bridge_id = 1
dest_chain = "base"
input_token = "{WETH_MAINNET}"
output_token = "{WETH_BASE}"
recipient = "{SAFE}"

[safes.base-dest]
chain = "base"
safe = "{SAFE}"
module = "{MODULE}"
rootfile = "local:{rootfile}"
"#,
        db = dir.join("e2e.db").display(),
        audit = dir.join("audit.jsonl").display(),
    );
    toml::from_str(&toml).expect("fork settings parse")
}

/// Build a full `PipelineCtx` mirroring what `Service::new` assembles in
/// `src/tools/mod.rs` (copied from `tests/e2e_verify_setup.rs::build_ctx`).
async fn build_ctx(
    settings: &Settings,
    machine: &str,
    lib: InstructionLibrary,
    dir: &std::path::Path,
    wallet: Option<alloy::network::EthereumWallet>,
    operator: Option<Address>,
) -> PipelineCtx {
    let providers = Providers::from_settings(settings).await.expect("providers");
    let mut libraries = BTreeMap::new();
    libraries.insert(machine.to_string(), lib);
    let store = Arc::new(Mutex::new(IndexerStore::open(&dir.join("e2e.db")).unwrap()));
    PipelineCtx {
        setup_cache: std::sync::Arc::new(orbit_mcp::setup::cache::VerificationCache::new()),
        send_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
        send_gate: orbit_mcp::writes::send_gate::SendGate::at(
            tempfile::tempdir().unwrap().keep().join("send.lock"),
        ),
        orbit_hook: std::sync::Arc::new(orbit_mcp::orbit_hook::OrbitHook::default()),
        settings: settings.clone(),
        providers,
        libraries: Arc::new(libraries),
        rehearsal: store.clone().into(),
        indexer: store,
        wallet,
        operator,
        receipts: Arc::new(SimReceiptStore::new(settings.mcp.sim_receipt_ttl_blocks)),
        forks: Arc::new(ForkManager::new()),
        audit: Arc::new(AuditLog::open(&dir.join("audit.jsonl")).unwrap()),
        tenderly: None,
        mandates: Arc::new(MandateRegistry::new(settings)),
        staleness: Arc::new(FileStaleness { path: None }),
        feed: FeedCache::new(),
        provenance: std::sync::Arc::default(),
        severity: Arc::new(StaticSeverity::from_env(true)),
        quotes: Arc::new(QuoteStore::new(settings.mcp.quote_ttl_s)),
        adapters: Vec::new(),
    }
}

/// The typed `CallSpec::Bridge` under test in Test 1/Test 2: 1e15 WETH mainnet ->
/// base WETH, with the Safe itself as recipient and no bridge-side deadline
/// override.
fn bridge_call() -> CallSpec {
    CallSpec::Bridge {
        order: BridgeOrderArgs {
            bridge_id: 1,
            dest_chain: "base".into(),
            recipient: Some(SAFE.to_string()),
            input_token: WETH_MAINNET.into(),
            output_token: WETH_BASE.into(),
            input_amount: "1000000000000000".into(),
            min_output_amount: "990000000000000".into(),
            amounts: Default::default(),
            fill_deadline_offset_s: None,
            cctp_finality: None,
        },
    }
}

/// WETH9 keeps `balanceOf` at storage slot 3.
const WETH9_BALANCE_SLOT: u64 = 3;

/// Credit the Safe with `bridge_call()`'s input (10x) of WETH on the fork (harness
/// set-up, not a transfer). `refuse_short_bridge` refuses a bridge larger than the
/// Safe's balance before the setup gate, and the live Safe holds no WETH.
async fn fund_safe_weth(anvil_url: &str) {
    let provider =
        alloy::providers::ProviderBuilder::new().connect_http(anvil_url.parse().unwrap());
    let safe: Address = SAFE.parse().unwrap();
    let weth: Address = WETH_MAINNET.parse().unwrap();
    let want = alloy::primitives::U256::from(10_000_000_000_000_000u64); // 0.01 WETH
    let slot = alloy::primitives::keccak256(
        [
            safe.into_word().as_slice(),
            alloy::primitives::U256::from(WETH9_BALANCE_SLOT)
                .to_be_bytes::<32>()
                .as_slice(),
        ]
        .concat(),
    );
    let _: serde_json::Value = provider
        .raw_request(
            "anvil_setStorageAt".into(),
            (weth, slot, alloy::primitives::B256::from(want)),
        )
        .await
        .expect("set WETH balance");
    let held = orbit_mcp::chain::module::IERC20::new(weth, &provider)
        .balanceOf(safe)
        .call()
        .await
        .expect("WETH balanceOf");
    assert_eq!(held, want, "the fork's WETH balance slot moved");
}

fn spawn_fork() -> alloy::node_bindings::AnvilInstance {
    let fork_rpc = std::env::var("ORBIT_E2E_RPC_MAINNET")
        .unwrap_or_else(|_| "https://ethereum-rpc.publicnode.com".to_string());
    let anvil = Anvil::new()
        .fork(&fork_rpc)
        .arg("--hardfork")
        .arg("osaka")
        .try_spawn()
        .expect("anvil spawn (foundry installed?)");
    println!("anvil fork at {}", anvil.endpoint());
    anvil
}

/// Test 1: the full pipeline entrypoint refuses a fully-typed native
/// `CallSpec::Bridge` with `Error::SetupIncomplete` even with a bogus/absent sim
/// receipt (the gate runs before the receipt peek, see `execute_with_policy_inner`
/// in `src/pipeline/mod.rs`), and sends nothing: operator nonce and block number
/// are unchanged.
///
/// On the live module `getBridgeEncoder(1)` reverts, so `BridgeEncoder` and
/// `BridgeRoute` come back `unverified`, never `missing`. Verifiably `missing`
/// are the recipient for bridgeId 1 / base and the max-loss-bps cap, both
/// surfaced with fix instructions (`addRecipient`, `setMaxBridgeLossBps`).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn bridge_preflight_refuses_typed_no_send() {
    if !e2e_accounts::configured(&[&SAFE, &MODULE]) {
        return;
    }
    let anvil = spawn_fork();
    let url = anvil.endpoint();
    fund_safe_weth(&url).await;

    unsafe { std::env::set_var("E2E_PK", ANVIL_KEY0) };
    let dir = tempfile::tempdir().unwrap();
    let settings = fork_settings(&url, dir.path());
    let machine = "uniswap-x-filler";
    let cfg = settings.machines[machine].clone();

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

    let operator: Address = ANVIL_ADDR0.parse().unwrap();
    let call = bridge_call();

    let wallet = build_wallet(&settings.signer, settings.mcp.dev_mode)
        .await
        .expect("wallet")
        .expect("signer configured");
    let ctx = build_ctx(
        &settings,
        machine,
        lib,
        dir.path(),
        Some(wallet),
        Some(operator),
    )
    .await;

    // Read-only invariant window spans the whole test.
    let nonce_before = provider.get_transaction_count(operator).await.unwrap();
    let block_before = provider.get_block_number().await.unwrap();

    let core = ExecuteArgsCore {
        sim_receipt: "nonexistent".into(),
        idempotency_key: "e2e-bridge-refuse-1".into(),
        initiator: "agent".into(),
        target: ExecTarget::Dev,
    };
    let res = pipeline::execute_with_policy(
        &ctx,
        machine,
        &call,
        core,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await;
    let (instructions, checks_json) = match res {
        Err(Error::SetupIncomplete {
            machine: m,
            instructions,
            checks_json,
            ..
        }) => {
            assert_eq!(m, machine);
            (instructions, checks_json)
        }
        other => panic!(
            "expected SetupIncomplete from execute_with_policy, got {:?}",
            other
        ),
    };
    println!("execute_with_policy refused typed: {instructions}");
    assert!(
        instructions.contains("addRecipient"),
        "instructions: {instructions}"
    );

    // Confirm the two verifiably-missing gates (recipient + loss cap) are
    // both present as `missing`.
    let checks: Vec<serde_json::Value> =
        serde_json::from_str(&checks_json).expect("checks_json parses");
    let checks_str = serde_json::to_string(&checks).unwrap();
    println!("SetupIncomplete checks payload: {checks_str}");
    let find = |prefix: &str| {
        checks
            .iter()
            .find(|c| {
                c["requirement"]
                    .as_str()
                    .is_some_and(|r| r.starts_with(prefix))
            })
            .unwrap_or_else(|| panic!("no check starting with `{prefix}` in {checks_str}"))
    };
    let recipient = find("bridge_recipient:1");
    assert_eq!(recipient["status"], "missing", "{recipient}");
    let loss_cap = find("bridge_loss_cap:1");
    assert_eq!(loss_cap["status"], "missing", "{loss_cap}");
    assert!(
        checks_str.contains("setMaxBridgeLossBps") || instructions.contains("setMaxBridgeLossBps"),
        "loss-cap fix instruction must mention setMaxBridgeLossBps: {checks_str}"
    );

    let nonce_after = provider.get_transaction_count(operator).await.unwrap();
    let block_after = provider.get_block_number().await.unwrap();
    assert_eq!(
        nonce_before, nonce_after,
        "operator nonce must be unchanged — no tx sent"
    );
    assert_eq!(
        block_before, block_after,
        "block number must be unchanged — no tx mined"
    );

    println!("bridge_preflight_refuses_typed_no_send complete");
}

/// Test 2: `simulate_with_policy` (backend `None`, forced to the fork backend for
/// `CallSpec::Bridge`, see `src/pipeline/mod.rs`) never hard-blocks on setup
/// gaps, but the raw send reverts on the fork (RouteNotRegistered / no
/// recipient), so `success` is `false` and the resulting `sim_failed` policy
/// block carries both the settlement caveat (`settlement.status ==
/// "not_confirmed_by_sim"`) and the same `setup_gaps` Test 1 pins.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn bridge_sim_carries_settlement_caveat() {
    if !e2e_accounts::configured(&[&SAFE, &MODULE]) {
        return;
    }
    let anvil = spawn_fork();
    let url = anvil.endpoint();
    fund_safe_weth(&url).await;

    unsafe { std::env::set_var("E2E_PK", ANVIL_KEY0) };
    let dir = tempfile::tempdir().unwrap();
    let settings = fork_settings(&url, dir.path());
    let machine = "uniswap-x-filler";
    let cfg = settings.machines[machine].clone();

    let lib = InstructionLibrary::load(
        cfg.rootfile
            .as_ref()
            .expect("test fixture configures a rootfile"),
    )
    .await
    .expect("rootfile loads");
    let operator: Address = ANVIL_ADDR0.parse().unwrap();
    let call = bridge_call();

    let wallet = build_wallet(&settings.signer, settings.mcp.dev_mode)
        .await
        .expect("wallet")
        .expect("signer configured");
    let ctx = build_ctx(
        &settings,
        machine,
        lib,
        dir.path(),
        Some(wallet),
        Some(operator),
    )
    .await;

    let sim = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &call,
        None,
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .expect("simulate_with_policy runs even though the call is doomed");
    println!(
        "sim: success={} backend={:?} error={:?}",
        sim.success, sim.backend, sim.error
    );
    assert!(
        !sim.success,
        "the bridge sim must revert (no recipient / route unregistered) — that's the gap under test"
    );

    let policy = sim
        .policy
        .as_ref()
        .expect("policy block present even on sim failure");
    let policy_str = serde_json::to_string_pretty(policy).unwrap();
    println!("sim policy block: {policy_str}");

    let settlement = policy
        .get("settlement")
        .expect("settlement caveat present on sim-failed bridge policy");
    assert_eq!(
        settlement.get("status").and_then(|v| v.as_str()),
        Some("not_confirmed_by_sim"),
        "{policy_str}"
    );

    let gaps = policy
        .get("setup_gaps")
        .expect("setup_gaps present in the sim-failed policy block");
    let gap_instructions = gaps
        .get("instructions")
        .and_then(|v| v.as_array())
        .expect("setup_gaps.instructions is an array");
    assert!(
        gap_instructions
            .iter()
            .any(|v| v.as_str().is_some_and(|s| s.contains("addRecipient"))),
        "setup_gaps.instructions must mention addRecipient: {policy_str}"
    );

    println!("bridge_sim_carries_settlement_caveat complete");
}

/// Build a synthetic pending-bridge `OperationRow` (kind "bridge", status
/// "pending") as the pipeline would persist one after a send, modeled on
/// `bridges::resolve`'s own unit test fixture.
fn synthetic_pending_op(
    id: &str,
    machine: &str,
    fill_deadline_unix: i64,
    now: i64,
    scanned: Option<(u64, i64)>,
) -> OperationRow {
    let detail = PendingBridge {
        bridge: BridgeKind::AcrossV4.label().to_string(),
        bridge_id: 1,
        source_chain: "mainnet".to_string(),
        dest_chain: "base".to_string(),
        dest_chain_id: 8453,
        input_token: WETH_MAINNET.to_string(),
        output_token: WETH_BASE.to_string(),
        input_amount: "1000000000000000".to_string(),
        min_output_amount: "990000000000000".to_string(),
        output_amount: "1000000000000000".to_string(),
        recipient: SAFE.to_string(),
        deposit_id: Some("42".to_string()),
        source_tx: Some("0xabc".to_string()),
        sent_block: Some(1),
        sent_unix: now,
        fill_deadline_unix: Some(fill_deadline_unix),
        state: BridgeState::Sent,
        received_tx: None,
        received_amount: None,
        shortfall: None,
        timeout_notified: false,
        dest_scan_from: scanned.map(|(block, _)| block),
        dest_scan_window: None,
        refund_scan_from: None,
        dest_scanned_unix: scanned.map(|(_, at)| at),
        tracking: None,
        claim_tx: None,
        claim_submitted_unix: None,
        attestation_status: None,
        escalation_notified: false,
        forward_state: None,
        settled_by: None,
        cctp_route: None,
    };
    OperationRow {
        id: id.to_string(),
        machine: machine.to_string(),
        kind: "bridge".to_string(),
        status: status::PENDING.to_string(),
        reason_code: None,
        reason: None,
        remediation: None,
        tx_hash: Some("0xabc".into()),
        detail_json: serde_json::to_string(&detail).unwrap(),
        created_unix: now,
        updated_unix: now,
    }
}

/// Test 3: a store-only pin against the fork's own settings, where `base` is a
/// destination machine with no `[rpc_urls.base]` entry. A synthetic pending
/// bridge op with a future `fill_deadline_unix` survives one `poll_pending` pass
/// unchanged with no events; re-seeding it with a past deadline flips it to
/// `timed_out` (still `pending` at the op-row level, still watched for a late
/// fill or refund) and emits exactly one `BridgeTimedOut` event; a third pass
/// adds no second event.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn bridge_tracker_reconciles_synthetic_op() {
    if !e2e_accounts::configured(&[&SAFE, &MODULE]) {
        return;
    }
    let anvil = spawn_fork();
    let url = anvil.endpoint();

    unsafe { std::env::set_var("E2E_PK", ANVIL_KEY0) };
    let dir = tempfile::tempdir().unwrap();
    let settings = fork_settings(&url, dir.path());
    let machine = "uniswap-x-filler";

    let providers = Providers::from_settings(&settings)
        .await
        .expect("providers");
    assert!(
        providers.get("base").is_err(),
        "test setup: dest_chain `base` must have no configured RPC"
    );

    let store = Arc::new(Mutex::new(
        IndexerStore::open(&dir.path().join("e2e.db")).unwrap(),
    ));

    // --- Pass 1: future deadline, must stay pending, no events. ---
    let now = 1_800_000_000i64;
    let future_deadline = now + 10_000;
    let op_future = synthetic_pending_op("bridge-op-future", machine, future_deadline, now, None);
    store.lock().unwrap().record_operation(&op_future).unwrap();

    poll_pending(&store, &providers, &settings, None, now).await;

    let row = store
        .lock()
        .unwrap()
        .get_operation("bridge-op-future")
        .unwrap()
        .expect("op present");
    assert_eq!(
        row.status,
        status::PENDING,
        "future deadline must stay pending: {:?}",
        row
    );
    let detail: PendingBridge = serde_json::from_str(&row.detail_json).unwrap();
    assert_eq!(
        detail.state,
        BridgeState::Sent,
        "no premature timeout: {:?}",
        detail
    );
    let events_after_pass1 = store
        .lock()
        .unwrap()
        .events_between(machine, 0, u64::MAX, 100)
        .unwrap();
    assert!(
        events_after_pass1
            .iter()
            .all(|e| e.kind != "BridgeTimedOut"),
        "no BridgeTimedOut before the deadline: {:?}",
        events_after_pass1
    );
    println!(
        "pass 1 (future deadline): status={}, state={:?}, events={}",
        row.status,
        detail.state,
        events_after_pass1.len()
    );

    // --- Pass 2a: a PAST deadline that nobody scanned the destination for
    // must NOT time out: a clock cannot witness the destination chain
    // (`bridges::resolve::entitled_to_time_out`; this setup has no Base RPC,
    // so no scan can run). ---
    let past_deadline = now - 100_000;
    let op_unscanned = synthetic_pending_op(
        "bridge-op-past-unscanned",
        machine,
        past_deadline,
        now,
        None,
    );
    store
        .lock()
        .unwrap()
        .record_operation(&op_unscanned)
        .unwrap();
    poll_pending(&store, &providers, &settings, None, now).await;
    let unscanned = store
        .lock()
        .unwrap()
        .get_operation("bridge-op-past-unscanned")
        .unwrap()
        .expect("op present");
    let unscanned: PendingBridge = serde_json::from_str(&unscanned.detail_json).unwrap();
    assert_eq!(unscanned.state, BridgeState::Sent, "{unscanned:?}");

    // --- Pass 2b: the same, with a completed destination scan after the
    // deadline: must flip to timed_out + emit exactly one BridgeTimedOut. ---
    let op_past = synthetic_pending_op(
        "bridge-op-past",
        machine,
        past_deadline,
        now,
        Some((1, now)),
    );
    store.lock().unwrap().record_operation(&op_past).unwrap();

    poll_pending(&store, &providers, &settings, None, now).await;

    let row2 = store
        .lock()
        .unwrap()
        .get_operation("bridge-op-past")
        .unwrap()
        .expect("op present");
    assert_eq!(
        row2.status,
        status::PENDING,
        "timed-out bridge stays pending (still watched): {:?}",
        row2
    );
    let detail2: PendingBridge = serde_json::from_str(&row2.detail_json).unwrap();
    assert_eq!(detail2.state, BridgeState::TimedOut, "{:?}", detail2);

    let events_after_pass2: Vec<EventRow> = store
        .lock()
        .unwrap()
        .events_between(machine, 0, u64::MAX, 100)
        .unwrap();
    let timed_out: Vec<&EventRow> = events_after_pass2
        .iter()
        .filter(|e| e.kind == "BridgeTimedOut")
        .collect();
    assert_eq!(
        timed_out.len(),
        1,
        "exactly one BridgeTimedOut event after pass 2: {:?}",
        timed_out
    );
    println!(
        "pass 2 (past deadline): status={}, state={:?}, BridgeTimedOut events={}",
        row2.status,
        detail2.state,
        timed_out.len()
    );

    // --- Pass 3: no second event (dedupe). ---
    poll_pending(&store, &providers, &settings, None, now + 10).await;
    let events_after_pass3: Vec<EventRow> = store
        .lock()
        .unwrap()
        .events_between(machine, 0, u64::MAX, 100)
        .unwrap();
    let timed_out3: Vec<&EventRow> = events_after_pass3
        .iter()
        .filter(|e| e.kind == "BridgeTimedOut")
        .collect();
    assert_eq!(
        timed_out3.len(),
        1,
        "a third poll_pending pass must not duplicate the event: {:?}",
        timed_out3
    );

    println!("bridge_tracker_reconciles_synthetic_op complete");
}
