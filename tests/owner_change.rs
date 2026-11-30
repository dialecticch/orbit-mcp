#![cfg(feature = "write")]
//! `propose_owner_change`: any owner function, only through review.
//!
//! The refusals need no network: a function the module does not have, and a
//! module function that is not an owner function, are both refused by name
//! before anything is read or simulated.
//!
//! The fork tests walk the real flow on an anvil fork of Base: a 1-of-1 Safe
//! and a module for it are created there (the same scaffolding as makinax's
//! `fork_walk`), and the tool is called over the MCP wire. A change that
//! reverts as the Safe registers nothing; a change that succeeds is
//! registered, and `get_reviewed_batch_status` reports it pending under the
//! same Safe transaction hash.
//!
//! This product simulates Base only on Base Anvil (native B20 support), and
//! CI's `findings-suite` installs stock Foundry alone. The walk touches no B20
//! token, so by default the test fork of Base answers under Ethereum's chain
//! id (1) and the Safe is configured on `mainnet`, which the product
//! simulates with stock anvil: the flow under test is chain-generic. With
//! `BASE_ANVIL_TEST_BINARY` set to a Base Anvil binary, the same tests run
//! on `base` itself, simulated on that binary.
//!
//! Needs anvil (foundry) and a Base RPC that serves state at the pinned block:
//! - `ORBIT_FORK_RPC`: the fork source. Default: `https://mainnet.base.org`.
//! - `ORBIT_FORK_BLOCK`: the block to fork at. Default: [`FORK_BLOCK`].
//!
//! An unreachable source skips on a developer machine and fails under CI.
//!   cargo test --test owner_change -- --ignored

use std::time::Duration;

use alloy::{
    network::EthereumWallet,
    node_bindings::{Anvil, AnvilInstance},
    primitives::{Address, B256, Bytes, U256, address, keccak256},
    providers::{Provider, ProviderBuilder},
    signers::local::PrivateKeySigner,
    sol,
    sol_types::SolCall,
};
use orbit_mcp::{cli::call_tool, settings::Settings};

const DEFAULT_FORK_RPC: &str = "https://mainnet.base.org";
/// The pinned Base block, the same as makinax's `fork_walk`: the
/// module factory has free deployment on at this block.
const FORK_BLOCK: u64 = 51_790_000;

/// The Makina module factory on Base (`ModuleFactory`, a proxy).
const MODULE_FACTORY: Address = address!("6d4131Ca2c0417D29760D2e860dE62D432C3F5eB");
/// Canonical Safe 1.4.1 deployments (same address on every chain).
const SAFE_PROXY_FACTORY: Address = address!("4e1DCf7AD4e460CfD30791CCC4F9c8a4f820ec67");
const SAFE_L2_SINGLETON: Address = address!("29fcB43b46531BcA003ddC8FCB67FFE91900C762");

sol! {
    #[sol(rpc)]
    interface ISafeProxyFactory {
        function createProxyWithNonce(address singleton, bytes initializer, uint256 saltNonce)
            external returns (address proxy);
    }

    function setup(
        address[] owners,
        uint256 threshold,
        address to,
        bytes data,
        address fallbackHandler,
        address paymentToken,
        uint256 payment,
        address paymentReceiver
    );

    struct ModuleInitParams {
        address safe;
        uint8 initialOperatingMode;
        bytes32 initialAllowedInstrRoot;
        uint256 initialMaxPositionIncreaseLossBps;
        uint256 initialMaxPositionDecreaseLossBps;
        uint256 initialInstrCooldownDuration;
        uint256 initialMaxSwapLossBps;
        uint256 initialSwapCooldownDuration;
    }

    #[sol(rpc)]
    interface IModuleFactory {
        function freeDeployment() external view returns (bool);
        function createModuleFree(ModuleInitParams params, bytes32 salt, bytes32 referralKey)
            external returns (address);
    }

    #[sol(rpc)]
    interface IOperators {
        function isOperator(address) external view returns (bool);
    }
}

/// Isolated settings: this test's state dir and config path, never the
/// developer's. `rpc` is the chain the Safe lives on.
fn settings(
    dir: &std::path::Path,
    chain: &str,
    rpc: &str,
    safe: Address,
    module: Address,
) -> Settings {
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[fork]
probe = "off"
timeout_ms = 180000

[rpc_urls]
{chain} = "{rpc}"

[safes.demo]
chain = "{chain}"
safe = "{safe}"
module = "{module}"
"#,
        db = dir.join("t.db").display(),
        audit = dir.join("audit.jsonl").display(),
    );
    let mut settings: Settings = toml::from_str(&toml).unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    settings.config_path = Some(dir.join("config.toml"));
    settings
}

fn offline(dir: &std::path::Path) -> Settings {
    settings(
        dir,
        "mainnet",
        "http://127.0.0.1:1",
        Address::repeat_byte(1),
        Address::repeat_byte(2),
    )
}

fn saved_reviews(dir: &std::path::Path) -> usize {
    std::fs::read_dir(
        dir.join("onboarding-reviewed-artifacts")
            .join(alloy::hex::encode("demo")),
    )
    .map(|d| d.count())
    .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_function_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let err = call_tool(
        offline(dir.path()),
        "propose_owner_change",
        serde_json::json!({"safe":"demo","function":"drainEverything","args":[]}),
    )
    .await
    .expect_err("a function the module does not have is refused");
    assert_eq!(
        err,
        "`drainEverything` is not a function of this module. Call list_owner_functions to see the owner functions."
    );
    assert_eq!(saved_reviews(dir.path()), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_operator_only_function_is_refused_as_not_an_owner_function() {
    let dir = tempfile::tempdir().unwrap();
    for function in ["managePosition", "swap"] {
        let err = call_tool(
            offline(dir.path()),
            "propose_owner_change",
            serde_json::json!({"safe":"demo","function":function,"args":[]}),
        )
        .await
        .expect_err("an operator function is never an owner change");
        assert_eq!(
            err,
            format!(
                "`{function}` is not an owner function, so it cannot be proposed as an owner change. Call list_owner_functions to see the ones that can."
            )
        );
    }
    assert_eq!(saved_reviews(dir.path()), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn values_that_do_not_fit_the_function_are_refused_before_any_network() {
    let dir = tempfile::tempdir().unwrap();
    let err = call_tool(
        offline(dir.path()),
        "propose_owner_change",
        serde_json::json!({"safe":"demo","function":"addOperator","args":[]}),
    )
    .await
    .expect_err("a missing argument is refused");
    assert_eq!(
        err,
        "The values given for `addOperator` do not fit: it needs 1 and got 0."
    );
    let err = call_tool(
        offline(dir.path()),
        "propose_owner_change",
        serde_json::json!({"safe":"demo","function":"addOperator","args":["not-an-address"]}),
    )
    .await
    .expect_err("a value of the wrong type is refused");
    assert!(
        err.starts_with("The values given for `addOperator` do not fit: arg `not-an-address`"),
        "{err}"
    );
    assert_eq!(saved_reviews(dir.path()), 0);
}

// ── Fork ────────────────────────────────────────────────────────────────

async fn reachable_fork_source() -> Option<String> {
    let url = std::env::var("ORBIT_FORK_RPC")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| DEFAULT_FORK_RPC.to_string());
    let provider = ProviderBuilder::new().connect_http(url.parse().unwrap());
    let mut last = String::new();
    for attempt in 0..4u64 {
        match tokio::time::timeout(Duration::from_secs(20), provider.get_chain_id()).await {
            Ok(Ok(8453)) => return Some(url),
            Ok(Ok(other)) => panic!("ORBIT_FORK_RPC serves chain {other}, not Base (8453)"),
            Ok(Err(e)) => last = e.to_string(),
            Err(_) => last = "no answer within 20s".into(),
        }
        tokio::time::sleep(Duration::from_secs(2 << attempt)).await;
    }
    if std::env::var_os("CI").is_some() {
        panic!(
            "the fork source {url} is unreachable ({last}); under CI this fails rather than skipping"
        );
    }
    eprintln!("SKIPPED: the fork source {url} is unreachable ({last}). Set ORBIT_FORK_RPC.");
    None
}

fn fork_block() -> u64 {
    match std::env::var("ORBIT_FORK_BLOCK") {
        Ok(b) if !b.trim().is_empty() => b
            .trim()
            .parse()
            .unwrap_or_else(|e| panic!("ORBIT_FORK_BLOCK `{b}` is not a block number: {e}")),
        _ => FORK_BLOCK,
    }
}

/// The chain the Safe is configured on, and the Base Anvil binary when one
/// was supplied (see the module docs).
fn target() -> (&'static str, Option<String>) {
    match std::env::var("BASE_ANVIL_TEST_BINARY") {
        Ok(binary) if !binary.trim().is_empty() => ("base", Some(binary)),
        _ => ("mainnet", None),
    }
}

fn spawn_fork(source: &str, block: u64) -> AnvilInstance {
    let mut args = vec![
        "--hardfork".to_string(),
        makinax::ext::ForkConfig::default_hardfork(),
        "--retries".into(),
        "10".into(),
        "--fork-retry-backoff".into(),
        "2000".into(),
    ];
    if target().1.is_none() {
        // Stock anvil marks a fork of Base as the optimism family and then
        // reports it so; a child fork of it (the product's simulation) would
        // refuse the Ethereum hardfork it is given.
        args.extend([
            "--chain-id".into(),
            "1".into(),
            "--network".into(),
            "ethereum".into(),
        ]);
    }
    let mut last = String::new();
    for attempt in 0..4u64 {
        match Anvil::new()
            .fork(source)
            .fork_block_number(block)
            .args(args.clone())
            .timeout(120_000)
            .try_spawn()
        {
            Ok(anvil) => return anvil,
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(Duration::from_secs(5 << attempt));
    }
    panic!("anvil could not fork {source} at block {block}: {last}");
}

/// A fork of Base with a fresh 1-of-1 Safe and a module for it.
async fn safe_and_module() -> Option<(AnvilInstance, Address, Address)> {
    let block = fork_block();
    let source = reachable_fork_source().await?;
    let anvil = spawn_fork(&source, block);
    let deployer = anvil.addresses()[0];
    let rpc = ProviderBuilder::new()
        .wallet(EthereumWallet::from(PrivateKeySigner::from(
            anvil.keys()[0].clone(),
        )))
        .connect_http(anvil.endpoint_url())
        .erased();
    let initializer = setupCall {
        owners: vec![deployer],
        threshold: U256::from(1),
        to: Address::ZERO,
        data: Bytes::new(),
        fallbackHandler: Address::ZERO,
        paymentToken: Address::ZERO,
        payment: U256::ZERO,
        paymentReceiver: Address::ZERO,
    }
    .abi_encode();
    let safe_factory = ISafeProxyFactory::new(SAFE_PROXY_FACTORY, &rpc);
    let create_safe =
        safe_factory.createProxyWithNonce(SAFE_L2_SINGLETON, initializer.into(), U256::from(1));
    let safe = create_safe.call().await.expect("predict the Safe");
    let r = create_safe
        .send()
        .await
        .unwrap()
        .get_receipt()
        .await
        .unwrap();
    assert!(r.status(), "Safe creation reverted");
    let factory = IModuleFactory::new(MODULE_FACTORY, &rpc);
    assert!(
        factory.freeDeployment().call().await.unwrap(),
        "free deployment is off at block {block}; pin a block where it is on"
    );
    let create_module = factory.createModuleFree(
        ModuleInitParams {
            safe,
            initialOperatingMode: 0,
            initialAllowedInstrRoot: keccak256(b"owner change root"),
            initialMaxPositionIncreaseLossBps: U256::ZERO,
            initialMaxPositionDecreaseLossBps: U256::ZERO,
            initialInstrCooldownDuration: U256::ZERO,
            initialMaxSwapLossBps: U256::ZERO,
            initialSwapCooldownDuration: U256::ZERO,
        },
        keccak256(b"owner change test"),
        B256::ZERO,
    );
    let module = create_module.call().await.expect("predict the module");
    let r = create_module
        .send()
        .await
        .unwrap()
        .get_receipt()
        .await
        .unwrap();
    assert!(r.status(), "module creation reverted");
    Some((anvil, safe, module))
}

fn fork_settings(
    dir: &std::path::Path,
    anvil: &AnvilInstance,
    safe: Address,
    module: Address,
) -> Settings {
    let (chain, base_anvil) = target();
    let mut s = settings(dir, chain, &anvil.endpoint(), safe, module);
    s.fork.base_anvil_path = base_anvil.map(Into::into);
    s
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs anvil and a Base RPC; CI runs it with --ignored in findings-suite"]
async fn a_change_that_reverts_as_the_safe_registers_nothing() {
    let Some((anvil, safe, module)) = safe_and_module().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let s = fork_settings(dir.path(), &anvil, safe, module);
    // Removing an address that is not an operator reverts `NotOperator`.
    let stranger = Address::repeat_byte(0x42);
    let err = call_tool(
        s,
        "propose_owner_change",
        serde_json::json!({"safe":"demo","function":"removeOperator","args":[stranger.to_string()]}),
    )
    .await
    .expect_err("a reverting change is refused");
    assert!(
        err.starts_with("This change fails when run as the Safe, so it was not registered: "),
        "{err}"
    );
    assert!(
        err.to_lowercase().contains("not_operator") || err.contains("NotOperator"),
        "the refusal carries the decoded revert: {err}"
    );
    assert_eq!(saved_reviews(dir.path()), 0, "nothing was registered");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs anvil and a Base RPC; CI runs it with --ignored in findings-suite"]
async fn a_valid_change_is_registered_and_reported_pending_under_the_same_hash() {
    let Some((anvil, safe, module)) = safe_and_module().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let s = fork_settings(dir.path(), &anvil, safe, module);
    let operator = Address::repeat_byte(0x24);
    let args = serde_json::json!({
        "safe":"demo","function":"addOperator","args":[operator.to_string()],
        "note":"Add the new operator"
    });
    let proposed = call_tool(s.clone(), "propose_owner_change", args.clone())
        .await
        .expect("a valid change is registered");
    assert_eq!(proposed["status"], "awaiting owner signatures");
    assert_eq!(proposed["already_registered"], false);
    assert_eq!(proposed["change"]["function"], "addOperator(address)");
    assert_eq!(proposed["simulation"]["status"], "verified");
    assert_eq!(proposed["note"], "Add the new operator");
    let id = proposed["reviewed_batch"].clone();
    assert_eq!(id["safe"], "demo");
    let hash = id["safe_tx_hash"].as_str().unwrap().to_string();
    let export = &proposed["tx_builder_json"];
    let chain_id = if target().0 == "base" { "8453" } else { "1" };
    assert_eq!(export["chainId"], chain_id);
    assert_eq!(export["transactions"].as_array().unwrap().len(), 1);
    assert_eq!(
        export["transactions"][0]["to"]
            .as_str()
            .unwrap()
            .parse::<Address>()
            .unwrap(),
        module
    );
    assert_eq!(saved_reviews(dir.path()), 1);

    // Nothing was sent: the live fork still has no such operator.
    let reader = ProviderBuilder::new().connect_http(anvil.endpoint_url());
    assert!(
        !IOperators::new(module, &reader)
            .isOperator(operator)
            .call()
            .await
            .unwrap()
    );

    let status = call_tool(s.clone(), "get_reviewed_batch_status", id.clone())
        .await
        .expect("the registered change has a status");
    assert_eq!(status["execution_status"], "pending");
    assert_eq!(status["status"], "awaiting owner signatures");
    assert_eq!(status["kind"], "owner_change");
    assert_eq!(status["safe_tx_hash"].as_str().unwrap(), hash);
    assert_eq!(status["nonce_matches"], true);
    assert_eq!(status["change"], proposed["change"]);

    // The same change at the same nonce is the same review, not a second one.
    let again = call_tool(s, "propose_owner_change", args)
        .await
        .expect("asking again returns the original review");
    assert_eq!(again["already_registered"], true);
    assert_eq!(again["reviewed_batch"], id);
    assert_eq!(again["tx_builder_json"], proposed["tx_builder_json"]);
    assert_eq!(saved_reviews(dir.path()), 1);
}
