#![cfg(feature = "write")]
//! Fork E2E for `verify_setup`: a live-module readiness report, the bridge four-gate preflight,
//! the execute-time hard-gate refusal (no on-chain send), and the read-only property.
//!
//! Integration test binaries cannot share code, so the constants, `Anvil` spawn pattern and
//! Safe-impersonation helper are copied from `tests/e2e_fork_execution.rs`.
//!
//! Requires `anvil` on PATH and a mainnet RPC. Run each test individually —
//! mainnet forking over a public RPC is slow:
//!   cargo test --test e2e_verify_setup <name> --features write -- --ignored --nocapture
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
    rpc::types::TransactionRequest,
    sol_types::SolCall,
};
use orbit_mcp::{
    Error,
    chain::{Providers, module::IMakinaXModule, signer::build_wallet},
    feed::FeedCache,
    indexer::IndexerStore,
    instructions::InstructionLibrary,
    pipeline::{self, PipelineCtx},
    policy::{FileStaleness, MandateRegistry, StaticSeverity},
    quotes::QuoteStore,
    safety::AuditLog,
    settings::Settings,
    setup::{CheckStatus, Fixer, preflight, probe, requirements},
    writes::{CallSpec, ExecTarget, ExecuteArgsCore, ForkManager, SimReceiptStore},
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
/// chain::chain_id_for("base") — Base mainnet chain id.
const BASE_CHAIN_ID: u64 = 8453;

/// Fork settings: the live `uniswap-x-filler` machine extended with:
///  - a guardian address (drives the `guardian_authorized` requirement),
///  - a bridge intent (Across, bridgeId 1, mainnet WETH -> base WETH),
///  - a destination-chain PLACEHOLDER machine on "base" so `requirements::derive` emits
///    `dest_safe_consistent:base`, with no `[rpc_urls.base]` entry: the probe takes the
///    no-provider `unverified` path (unverified != missing) instead of reading a destination Safe.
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

/// Send a tx from an impersonated account on the fork.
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
            assert!(r.status(), "impersonated tx reverted: {:?}", hash);
            return hash;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("no receipt for impersonated tx {:?}", hash);
}

/// Build a full `PipelineCtx` mirroring what `Service::new` assembles in `src/tools/mod.rs`,
/// reconstructed from public API because the `#[cfg(test)]` helper is not visible here.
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

/// The live-module `verify_setup` report: root/pause/suspend are healthy; the Across encoder is
/// registered but route/recipient/loss-cap are not, each attributed to the correct fixer; the
/// curator rootfile has no bridge instruction; the destination Safe check is `unverified` (no base
/// RPC configured), never `missing`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn verify_setup_report_on_live_fork() {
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

    let reqs = requirements::derive(machine, &cfg, &lib, &settings, None);
    let checks = probe::run_checks(&providers, &settings, machine, &cfg, &lib, &reqs).await;
    let labels: Vec<&str> = checks.iter().map(|c| c.requirement.as_str()).collect();
    println!("derived checks: {:?}", labels);

    let find = |label: &str| {
        checks
            .iter()
            .find(|c| c.requirement == label)
            .unwrap_or_else(|| panic!("no check `{label}` among {:?}", labels))
    };
    let find_prefix = |prefix: &str| {
        checks
            .iter()
            .find(|c| c.requirement.starts_with(prefix))
            .unwrap_or_else(|| panic!("no check starting with `{prefix}` among {:?}", labels))
    };

    let root = find("root_matches");
    assert_eq!(root.status, CheckStatus::Ok, "{:?}", root);
    let not_paused = find("not_paused");
    assert_eq!(not_paused.status, CheckStatus::Ok, "{:?}", not_paused);
    let not_suspended = find("not_suspended");
    assert_eq!(not_suspended.status, CheckStatus::Ok, "{:?}", not_suspended);

    // A failed read of `getBridgeEncoder(1)` is `unverified`, never `missing`. Live state moves, so
    // this pins the rule: a read that answers is `ok` and names the encoder; a read that reverts is
    // `unverified` and names the call.
    let encoder = find("bridge_encoder:1");
    match encoder.status {
        CheckStatus::Ok => assert!(encoder.detail.contains("encoder 0x"), "{:?}", encoder),
        CheckStatus::Unverified => {
            assert!(encoder.detail.contains("getBridgeEncoder"), "{:?}", encoder)
        }
        _ => panic!("a bridge encoder read is ok or unverified, never {encoder:?}"),
    }

    let recipient = find_prefix("bridge_recipient:1");
    assert_eq!(recipient.status, CheckStatus::Missing, "{:?}", recipient);
    let recipient_fix = recipient
        .fix
        .as_ref()
        .expect("missing check must carry a fix");
    assert_eq!(recipient_fix.owner, Fixer::SafeOwner);
    assert!(
        recipient_fix.params.get("calldata").is_some(),
        "{:?}",
        recipient_fix.params
    );

    let loss_cap = find("bridge_loss_cap:1");
    assert_eq!(loss_cap.status, CheckStatus::Missing, "{:?}", loss_cap);
    let loss_cap_fix = loss_cap
        .fix
        .as_ref()
        .expect("missing check must carry a fix");
    assert_eq!(loss_cap_fix.owner, Fixer::SafeOwner);
    assert!(
        loss_cap_fix.params.get("calldata_50bps").is_some(),
        "{:?}",
        loss_cap_fix.params
    );

    // Route: the `BridgeRoute` probe reads `getBridgeEncoder` first, so a reverting encoder read
    // makes route `unverified` too, not `missing`. Accept either non-`ok` outcome and record which
    // was observed.
    let route = find_prefix("bridge_route:1");
    assert_ne!(
        route.status,
        CheckStatus::Ok,
        "route must not be ok live (unset per 2026-07-17 verification): {:?}",
        route
    );
    match route.status {
        CheckStatus::Missing => {
            let fix = route.fix.as_ref().expect("missing check must carry a fix");
            assert_eq!(fix.owner, Fixer::Makina, "{:?}", fix);
            println!("bridge_route:1 = MISSING, fix.owner = Makina (as expected live)");
        }
        CheckStatus::Unverified => {
            println!(
                "bridge_route:1 = UNVERIFIED (encoder getter shape differs from expectation): {}",
                route.detail
            );
        }
        CheckStatus::Ok => unreachable!("excluded above"),
    }

    let dest_safe = find("dest_safe_consistent:base");
    assert_eq!(dest_safe.status, CheckStatus::Unverified, "{:?}", dest_safe);
    assert!(dest_safe.detail.contains("no provider"), "{:?}", dest_safe);

    let report = orbit_mcp::setup::assemble(machine, &cfg.chain, checks.clone());
    println!(
        "verify_setup report: {}",
        serde_json::to_string_pretty(&report).unwrap()
    );
    assert!(!report.ready, "at least the bridge gaps keep ready=false");

    println!("verify_setup_report_on_live_fork complete");
}

/// The execute-time hard gate refuses a raw `sendOutBridgeTransfer` typed (`Error::SetupIncomplete`,
/// instructions mentioning `addRecipient`) and sends nothing on-chain, even with a bogus or absent
/// sim receipt: `execute_with_policy` runs `preflight::gate` before the receipt peek. The policy
/// block of `simulate_with_policy` also carries `setup_gaps` with the same `addRecipient` instruction.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn preflight_refuses_bridge_and_sends_nothing() {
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
    let safe: Address = SAFE.parse().unwrap();
    let weth_mainnet: Address = WETH_MAINNET.parse().unwrap();

    let order = IMakinaXModule::BridgeOrder {
        bridgeId: 1,
        destinationChainId: U256::from(BASE_CHAIN_ID),
        recipient: safe,
        inputToken: weth_mainnet,
        inputAmount: U256::from(1_000_000_000_000_000u64), // 1e15
        minOutputAmount: U256::from(1u64),
        extraData: Default::default(),
    };
    let data = IMakinaXModule::sendOutBridgeTransferCall { order }.abi_encode();
    let call = CallSpec::Raw {
        to: MODULE.to_string(),
        data: format!("0x{}", alloy::primitives::hex::encode(&data)),
        value: None,
    };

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
    let lib = ctx.lib(machine).unwrap();

    // Read-only invariant window spans the whole test, including the isolated `gate` check below.
    let nonce_before = provider.get_transaction_count(operator).await.unwrap();
    let block_before = provider.get_block_number().await.unwrap();

    // (a) Sanity: the gate function itself, in isolation.
    let gate_err = preflight::gate(&ctx, machine, &cfg, lib, &call)
        .await
        .unwrap_err();
    match &gate_err {
        Error::SetupIncomplete {
            machine: m,
            instructions,
            ..
        } => {
            assert_eq!(m, machine);
            assert!(
                instructions.contains("addRecipient"),
                "instructions: {instructions}"
            );
        }
        other => panic!(
            "expected SetupIncomplete from preflight::gate, got {:?}",
            other
        ),
    }

    // (b) The real pipeline entrypoint, with a bogus/absent sim receipt: refuses typed with
    // `Error::SetupIncomplete`, not a receipt error.
    let core = ExecuteArgsCore {
        sim_receipt: "nonexistent".into(),
        idempotency_key: "verify-setup-bridge-refuse-1".into(),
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
    match res {
        Err(Error::SetupIncomplete { instructions, .. }) => {
            assert!(
                instructions.contains("addRecipient"),
                "instructions: {instructions}"
            );
            println!("execute_with_policy refused typed: {instructions}");
        }
        other => panic!(
            "expected SetupIncomplete from execute_with_policy, got {:?}",
            other
        ),
    }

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

    // (c) `simulate_with_policy` never hard-blocks on setup gaps (simulation is diagnostic), but its
    // policy block carries `setup_gaps` alongside the decoded revert even though the sim fails on-chain.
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
    // The revert is `unauthorized_caller` (the anvil default signer is not a registered operator);
    // the assertion is shape-only and does not depend on the specific decoded error.
    assert!(
        !sim.success,
        "the bridge sim must revert — that's the gap under test"
    );
    let policy = sim
        .policy
        .as_ref()
        .expect("policy block present even on sim failure");
    let policy_str = serde_json::to_string(policy).unwrap();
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

    println!("preflight_refuses_bridge_and_sends_nothing complete");
}

/// The whole `verify_setup` probe — bridge intents
/// included — never changes chain state and never needs a wallet.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn verify_setup_is_read_only() {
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

    // wallet: None throughout — the property under test.
    let ctx = build_ctx(&settings, machine, lib, dir.path(), None, None).await;
    assert!(ctx.wallet.is_none());
    let lib = ctx.lib(machine).unwrap();

    let provider = ctx.providers.get("mainnet").expect("provider");
    let nonce_before = provider.get_transaction_count(operator).await.unwrap();
    let block_before = provider.get_block_number().await.unwrap();

    let reqs = requirements::derive(machine, &cfg, lib, &ctx.settings, ctx.operator);
    let checks = probe::run_checks(&ctx.providers, &ctx.settings, machine, &cfg, lib, &reqs).await;
    assert!(!checks.is_empty());
    assert!(
        checks.iter().any(|c| c.requirement.starts_with("bridge_")),
        "bridge intents must be included in the probed set: {:?}",
        checks.iter().map(|c| &c.requirement).collect::<Vec<_>>()
    );

    let nonce_after = provider.get_transaction_count(operator).await.unwrap();
    let block_after = provider.get_block_number().await.unwrap();
    assert_eq!(
        nonce_before, nonce_after,
        "verify_setup must never change any nonce"
    );
    assert_eq!(
        block_before, block_after,
        "verify_setup must never mine a block"
    );

    println!(
        "verify_setup_is_read_only: {} checks probed, block/nonce unchanged, wallet=None throughout",
        checks.len()
    );
}

/// Impersonate the Safe to `addRecipient(base, SAFE)`
/// and `setMaxBridgeLossBps(1, 50)`; re-probing flips both checks to `ok`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn fixing_recipient_flips_check_to_ok() {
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

    let safe: Address = SAFE.parse().unwrap();
    let module_addr: Address = MODULE.parse().unwrap();

    let reqs = requirements::derive(machine, &cfg, &lib, &settings, None);
    let before = probe::run_checks(&providers, &settings, machine, &cfg, &lib, &reqs).await;
    let recipient_before = before
        .iter()
        .find(|c| c.requirement.starts_with("bridge_recipient:1"))
        .expect("recipient check present");
    let loss_cap_before = before
        .iter()
        .find(|c| c.requirement == "bridge_loss_cap:1")
        .expect("loss cap check present");
    assert_eq!(
        recipient_before.status,
        CheckStatus::Missing,
        "{:?}",
        recipient_before
    );
    assert_eq!(
        loss_cap_before.status,
        CheckStatus::Missing,
        "{:?}",
        loss_cap_before
    );

    let add_recipient = IMakinaXModule::addRecipientCall {
        destinationChainId: U256::from(BASE_CHAIN_ID),
        recipient: safe,
    }
    .abi_encode();
    impersonated_send(provider, safe, module_addr, add_recipient).await;

    let set_loss_cap = IMakinaXModule::setMaxBridgeLossBpsCall {
        bridgeId: 1,
        maxLossBps: U256::from(50u64),
    }
    .abi_encode();
    impersonated_send(provider, safe, module_addr, set_loss_cap).await;

    let after = probe::run_checks(&providers, &settings, machine, &cfg, &lib, &reqs).await;
    let recipient_after = after
        .iter()
        .find(|c| c.requirement.starts_with("bridge_recipient:1"))
        .expect("recipient check present");
    let loss_cap_after = after
        .iter()
        .find(|c| c.requirement == "bridge_loss_cap:1")
        .expect("loss cap check present");
    assert_eq!(
        recipient_after.status,
        CheckStatus::Ok,
        "{:?}",
        recipient_after
    );
    assert_eq!(
        loss_cap_after.status,
        CheckStatus::Ok,
        "{:?}",
        loss_cap_after
    );

    println!("fixing_recipient_flips_check_to_ok: recipient + loss-cap both flipped missing -> ok");
}
