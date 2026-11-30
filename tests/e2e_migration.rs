//! Migration live-fork E2E (write build, anvil + live Base RPC): proves the
//! simulation machinery end to end. The generated batch executes on a fork as
//! the impersonated Safe against real module bytecode (the live module's code
//! cloned to a fresh address via anvil_setCode, giving factory-fresh storage),
//! and a deliberately mis-ordered batch is judged empirically.
//!
//! Run: cargo test --test e2e_migration -- --ignored --nocapture
//! Env: ORBIT_E2E_SAFE            the Safe under test (required; the tests skip without it)
//!      ORBIT_E2E_MODULE          its Base module (required by the Base test)
//!      ORBIT_E2E_MAINNET_MODULE  its mainnet module (required by the mainnet test)
//!      ORBIT_E2E_MAINNET_OPERATOR  that module's authorized operator (mainnet test)
//!      ORBIT_E2E_{BASE,MAINNET}_RPC, ORBIT_E2E_{BASE,MAINNET}_FORK_BLOCK  (optional)
#![cfg(feature = "write")]

use alloy::{
    primitives::Address,
    providers::{Provider, ProviderBuilder},
};
use orbit_mcp::{
    migrate::{batch, demo_snapshot, simulate},
    settings::Settings,
    setup::dyn_call::encode_call,
    writes::ForkManager,
};

#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

// The accounts come from the environment, so a module rotation needs no change
// here, and a stale one fails loudly with an error naming chain, block and
// address. `LIVE_MODULE` must have bytecode on Base. Forks default to the
// latest block, since free public RPCs 403 any explicit-block fork outside a
// short window; set ORBIT_E2E_{BASE,MAINNET}_FORK_BLOCK together with an
// archive RPC to pin a deterministic snapshot.
static LIVE_MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MODULE");
static LIVE_SAFE: E2eAccount = E2eAccount::new("ORBIT_E2E_SAFE");
const NEW_MODULE: &str = "0x00000000000000000000000000000000000000AA";
const BASE_RPC: &str = "https://base-rpc.publicnode.com";

// Fixture: the old mainnet module, fully configured, with live Aave positions
// (aUSDC + aweETH) and feed routes for the three underlyings only, plus its
// authorized operator.
const MAINNET_RPC: &str = "https://ethereum-rpc.publicnode.com";
static MAINNET_MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_MODULE");

fn env_or(var: &str, default: &str) -> String {
    std::env::var(var).unwrap_or_else(|_| default.to_string())
}

/// Fork `rpc`, optionally pinned via `block_env` (requires an archive RPC).
fn spawn_fork(rpc: &str, block_env: &str) -> (alloy::node_bindings::AnvilInstance, String) {
    let mut anvil = alloy::node_bindings::Anvil::new().fork(rpc);
    let mut pinned = "latest".to_string();
    if let Ok(b) = std::env::var(block_env) {
        anvil = anvil.fork_block_number(b.parse().expect("numeric fork block"));
        pinned = b;
    }
    let inst = anvil.try_spawn().expect("anvil spawn (foundry installed?)");
    (inst, pinned)
}

fn settings_with(url: &str, module: &str) -> Settings {
    let toml = format!(
        r#"
[mcp]
[rpc_urls]
base = "{url}"
[safes.demo]
chain = "base"
safe = "{LIVE_SAFE}"
module = "{module}"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#,
        root = env!("CARGO_MANIFEST_DIR"),
    );
    ::config::Config::builder()
        .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
        .build()
        .unwrap()
        .try_deserialize()
        .unwrap()
}

fn selector_of(sig: &str, dummy_args: &[&str]) -> String {
    let args: Vec<String> = dummy_args.iter().map(|s| s.to_string()).collect();
    let data = encode_call(sig, &args).unwrap();
    alloy::hex::encode(&data[..4])
}

#[tokio::test]
#[ignore = "spawns anvil forking live Base; assertions depend on the deployed module's validation — run manually with --ignored"]
async fn simulation_judges_batches_empirically_on_real_bytecode() {
    if !e2e_accounts::configured(&[&LIVE_SAFE, &LIVE_MODULE]) {
        return;
    }
    let rpc = env_or("ORBIT_E2E_BASE_RPC", BASE_RPC);
    let module = LIVE_MODULE.to_string();
    let (anvil, block) = spawn_fork(&rpc, "ORBIT_E2E_BASE_FORK_BLOCK");
    let url = anvil.endpoint();
    let provider = ProviderBuilder::new()
        .connect_http(url.parse().unwrap())
        .erased();

    // Clone the LIVE module's bytecode to a fresh address: real validation
    // logic, factory-fresh storage — the truthiest "new module" a fork makes.
    let live: Address = module.parse().unwrap();
    let fresh: Address = NEW_MODULE.parse().unwrap();
    let code = provider.get_code_at(live).await.expect("getCode(live)");
    assert!(
        !code.is_empty(),
        "fixture rot: module {module} has NO bytecode on chain `base` at block {block} (rpc {rpc}). \
         The pinned module was retired or the pin is wrong — point ORBIT_E2E_MODULE (and/or \
         ORBIT_E2E_BASE_FORK_BLOCK) at a maintained module."
    );
    let _: serde_json::Value = provider
        .raw_request(
            "anvil_setCode".into(),
            (fresh, format!("0x{}", alloy::hex::encode(&code))),
        )
        .await
        .expect("anvil_setCode");

    let settings = settings_with(&url, &module);
    let cfg = settings.machines["demo"].clone();
    let forks = ForkManager::new();

    // Fixture snapshot re-pointed at the live Safe/module.
    let mut snap = demo_snapshot("demo", 1_800_000_000);
    snap.safe = cfg.safe;
    snap.module = cfg.module;
    let st = batch::NewModuleState {
        code_present: true,
        new_enabled: false,
        old_enabled: true,
        prev_module: batch::sentinel(),
        ..Default::default()
    };
    let opts = batch::GenerateOpts {
        new_root: None,
        carry_root: None,
        drop: vec![],
        allow_incomplete: true,
    };
    let reqs = batch::FunctionalRequirements::default();
    let plan =
        batch::generate(&snap, fresh, &st, batch::Mode::Staged, &opts, &reqs, 1_000).unwrap();

    // 1) The generated (correctly ordered) batch must be JUDGED — never
    //    NotVerified: the fork is local and healthy.
    let verdict = simulate::simulate_plan(
        &settings,
        &forks,
        "demo",
        &cfg,
        None,
        &[],
        orbit_mcp::setup::ADVISORY_REQUIREMENTS,
        &snap,
        fresh,
        &plan,
        None,
        None,
    )
    .await;
    println!("ordered batch verdict: {}", verdict.summary_line());
    assert!(
        !matches!(verdict, simulate::SimVerdict::NotVerified { .. }),
        "local fork must simulate, not infra-fail: {}",
        verdict.summary_line()
    );

    // 2) Mis-ordered: move setAccountingCurrency to position 1 (before its
    //    feed route). If the deployed bytecode enforces the dependency this
    //    is judged Failed naming the call — empirical ordering validation.
    let acct_sel = selector_of(
        "setAccountingCurrency(address)",
        &["0x0000000000000000000000000000000000000000"],
    );
    let mut bad = plan.clone();
    if let Some(idx) = bad
        .batch_a
        .transactions()
        .iter()
        .position(|t| t.data.trim_start_matches("0x").starts_with(&acct_sel))
        && idx > 1
    {
        bad.batch_a.reorder_for_test(idx, 1);
        let verdict = simulate::simulate_plan(
            &settings,
            &forks,
            "demo",
            &cfg,
            None,
            &[],
            orbit_mcp::setup::ADVISORY_REQUIREMENTS,
            &snap,
            fresh,
            &bad,
            None,
            None,
        )
        .await;
        println!("mis-ordered batch verdict: {}", verdict.summary_line());
        assert!(
            !matches!(verdict, simulate::SimVerdict::NotVerified { .. }),
            "mis-ordered batch must be JUDGED (Failed/Incomplete), not infra-skipped"
        );
        if let simulate::SimVerdict::Failed { call_index, .. } = &verdict {
            assert_eq!(*call_index, 2, "the moved setAccountingCurrency is call #2");
        }
    }
}

/// `post_state()` against real mainnet module bytecode + storage (the fully
/// configured old module, with live Aave aUSDC/aweETH positions and feed routes
/// only for the three underlyings) using the real Aave rootfile. Derived
/// requirements must not demand direct feed routes for the two aToken position
/// tokens, which would make every such post-state INCOMPLETE and block strict
/// carry_root migrations.
///
/// Run: cargo test --test e2e_migration -- --ignored --nocapture
#[tokio::test]
#[ignore = "spawns anvil forking live mainnet; assertions depend on the deployed module's configuration — run manually with --ignored"]
async fn post_state_never_requires_position_token_feeds_on_live_module() {
    if !e2e_accounts::configured(&[&LIVE_SAFE, &MAINNET_MODULE]) {
        return;
    }
    let rpc = env_or("ORBIT_E2E_MAINNET_RPC", MAINNET_RPC);
    let module = MAINNET_MODULE.to_string();
    // The module's authorized operator is not recorded in the repository.
    let Ok(operator) = std::env::var("ORBIT_E2E_MAINNET_OPERATOR") else {
        eprintln!(
            "SKIPPED: set ORBIT_E2E_MAINNET_OPERATOR to the authorized operator of \
             ORBIT_E2E_MAINNET_MODULE to run this fork test"
        );
        return;
    };
    let (anvil, block) = spawn_fork(&rpc, "ORBIT_E2E_MAINNET_FORK_BLOCK");
    let url = anvil.endpoint();
    let provider = ProviderBuilder::new()
        .connect_http(url.parse().unwrap())
        .erased();
    let module_addr: Address = module.parse().unwrap();
    let code = provider
        .get_code_at(module_addr)
        .await
        .expect("getCode(module)");
    assert!(
        !code.is_empty(),
        "fixture rot: module {module} has NO bytecode on chain `mainnet` at block {block} (rpc {rpc}) — \
         point ORBIT_E2E_MAINNET_MODULE/ORBIT_E2E_MAINNET_FORK_BLOCK at a maintained module"
    );

    let toml = format!(
        r#"
[mcp]
[rpc_urls]
mainnet = "{url}"
[safes.mainnet_demo]
chain = "mainnet"
safe = "{LIVE_SAFE}"
module = "{module}"
rootfile = "local:{root}/tests/fixtures/mainnet-aave-20260708.toml"
"#,
        root = env!("CARGO_MANIFEST_DIR"),
    );
    let settings: Settings = ::config::Config::builder()
        .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
        .build()
        .unwrap()
        .try_deserialize()
        .unwrap();
    let cfg = settings.machines["mainnet_demo"].clone();
    let lib = orbit_mcp::instructions::InstructionLibrary::load(
        cfg.rootfile
            .as_ref()
            .expect("test fixture configures a rootfile"),
    )
    .await
    .expect("load mainnet Aave rootfile fixture");

    let (missing, passed, probes) = simulate::post_state(
        &url,
        &settings,
        "mainnet_demo",
        &cfg,
        Some(&lib),
        &[],
        orbit_mcp::setup::ADVISORY_REQUIREMENTS,
        module_addr,
        Some(operator.parse().unwrap()),
        None,
    )
    .await
    .expect("post_state must run against a healthy local fork");
    println!("missing: {missing:?}\npassed: {passed}\nprobes: {probes:?}");

    // Instruction-valued position tokens never appear as feed-route
    // requirements, no matter what else is missing.
    for position_token in [
        "0x98c23e9d8f34fefb1b7bd6a91b7ff122f4e16f5c",
        "0xbdfa7b7893081b35fb54027489e2bc7a38275129",
    ] {
        assert!(
            !missing
                .iter()
                .any(|m| m.to_lowercase().contains(position_token)),
            "position token {position_token} must not be a post-state requirement: {missing:?}"
        );
    }
    // The feed-route checks DID run and pass for the real routes (underlyings
    // only) — no vacuous pass.
    assert!(passed > 0, "post-state checks must actually run");
    assert!(
        !missing.iter().any(|m| m.starts_with("feed_route")),
        "the module's real routes (underlyings only) must satisfy every inferred feed requirement: {missing:?}"
    );
    // Both Aave accounting positions value correctly through their
    // instructions — the proof the position tokens need no direct feed.
    assert_eq!(
        probes.len(),
        2,
        "the fixture has two param-less accounting positions: {probes:?}"
    );
    assert!(
        probes.iter().all(|p| p.ok),
        "accountForPosition probes must pass: {probes:?}"
    );
}
