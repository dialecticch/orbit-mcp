//! Fork E2E for the operator-gated accounting read path (both build variants).
//!
//! accountForPosition[Batch] is `onlyOperator` on-chain: eth_calls must be
//! sent FROM a registered operator or they revert UnauthorizedCaller
//! (0x5c427cd9). This test proves — against the REAL gate on a mainnet fork,
//! never bypassed — that:
//!   1. reads without an operator `from` degrade to a typed, explained
//!      warning (and the doc still serves balances),
//!   2. reads with a wrong `from` fail the same way (the gate is real),
//!   3. reads with a registered operator `from` succeed, and every position
//!      carries valuation_source = "accounting_instruction"; the test fails
//!      if a fallback silently carries the values.
//!
//! Run: cargo test --test e2e_accounting_gate -- --ignored --nocapture
//! Env: ORBIT_E2E_RPC_MAINNET (default: https://ethereum-rpc.publicnode.com)
//!      ORBIT_E2E_MAINNET_MODULE  the module under test (required; the test skips without it)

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
    chain::{Providers, module::IMakinaXModule},
    indexer::IndexerStore,
    instructions::InstructionLibrary,
    portfolio::refresh_snapshot,
    settings::Settings,
};

#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

const SAFE: &str = "0xe599729C2EF323B5758211ee4908CF384Eb18E44";
static MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_MODULE");

fn settings(anvil_url: &str, dir: &std::path::Path) -> Settings {
    let rootfile = format!(
        "{}/tests/fixtures/mainnet-aave-20260708.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"

[rpc_urls]
mainnet = "{anvil_url}"

[safes.gate-test]
chain = "mainnet"
safe = "{SAFE}"
module = "{MODULE}"
rootfile = "local:{rootfile}"
default_context = true
"#,
        db = dir.join("t.db").display(),
    );
    toml::from_str(&toml).expect("settings parse")
}

async fn impersonated_send<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    from: Address,
    to: Address,
    data: Vec<u8>,
) {
    let _: () = provider
        .raw_request("anvil_impersonateAccount".into(), (from,))
        .await
        .expect("impersonate");
    let _: () = provider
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

#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn accounting_reads_respect_the_operator_gate() {
    if !e2e_accounts::configured(&[&MODULE]) {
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
    let dir = tempfile::tempdir().unwrap();
    let settings = settings(&anvil.endpoint(), dir.path());
    let cfg = &settings.machines["gate-test"];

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
    let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());

    // Leg 1: no operator `from` — the gate rejects address(0). The document
    // must still serve (balances, guardrails) with a typed, explained warning,
    // and NO position may silently carry accounting values.
    let doc = refresh_snapshot("gate-test", cfg, &lib, provider, None, &store, 60)
        .await
        .expect("doc must serve despite gated valuation (fix 3)");
    let gate_warning = doc
        .warnings
        .iter()
        .find(|w| w.contains("unauthorized_caller"))
        .unwrap_or_else(|| {
            panic!(
                "expected unauthorized_caller warning, got {:?}",
                doc.warnings
            )
        });
    assert!(
        gate_warning.contains("operator_address"),
        "warning must tell the user the remediation: {gate_warning}"
    );
    assert!(
        doc.positions
            .iter()
            .all(|p| p.valuation_source != "accounting_instruction"),
        "no accounting-sourced values may appear when the gate rejected the call"
    );
    assert!(
        !doc.guardrails.operating_mode.is_empty(),
        "guardrails still serve"
    );

    // Leg 2: WRONG from — proves the gate is real in this test, not bypassed.
    let stranger: Address = "0x00000000000000000000000000000000000dEaD1"
        .parse()
        .unwrap();
    let doc = refresh_snapshot("gate-test", cfg, &lib, provider, Some(stranger), &store, 60)
        .await
        .expect("doc serves");
    assert!(
        doc.warnings
            .iter()
            .any(|w| w.contains("unauthorized_caller")),
        "a non-operator from must be rejected by the gate: {:?}",
        doc.warnings
    );

    // Setup (legitimate on-chain admin, gate untouched): the Safe registers a
    // fresh test operator.
    let test_operator: Address = "0x1111111111111111111111111111111111111111"
        .parse()
        .unwrap();
    let module_addr: Address = MODULE.parse().unwrap();
    let safe: Address = SAFE.parse().unwrap();
    let add_op = IMakinaXModule::addOperatorCall {
        newOperator: test_operator,
    }
    .abi_encode();
    impersonated_send(provider, safe, module_addr, add_op).await;
    // The live Safe has disabled its modules (the valuation call reverts GS104);
    // re-enable this one on the fork. The gate under test is the operator check.
    alloy::sol! {
        function enableModule(address module) external;
        function isModuleEnabled(address module) external view returns (bool);
    }
    let enabled = provider
        .call(
            alloy::rpc::types::TransactionRequest::default()
                .to(safe)
                .input(
                    isModuleEnabledCall {
                        module: module_addr,
                    }
                    .abi_encode()
                    .into(),
                ),
        )
        .await
        .map(|out| out.last().copied() == Some(1))
        .unwrap_or(false);
    if !enabled {
        let enable = enableModuleCall {
            module: module_addr,
        }
        .abi_encode();
        impersonated_send(provider, safe, safe, enable).await;
    }
    let module = IMakinaXModule::new(module_addr, provider);
    assert!(
        module
            .isOperator(test_operator)
            .call()
            .await
            .expect("isOperator"),
        "setup: operator registration must be visible"
    );

    // Leg 3: operator `from` — canonical valuation works, and every position
    // is accounting-sourced; fails if a fallback silently carries the values.
    let doc = refresh_snapshot(
        "gate-test",
        cfg,
        &lib,
        provider,
        Some(test_operator),
        &store,
        60,
    )
    .await
    .expect("gated read with operator from");
    assert!(
        !doc.positions.is_empty(),
        "the rootfile has param-less accounting instructions; positions must be valued — warnings: {:?}",
        doc.warnings
    );
    for p in &doc.positions {
        assert_eq!(
            p.valuation_source, "accounting_instruction",
            "position {} must be valued canonically, got {} — warnings: {:?}",
            p.position_id, p.valuation_source, doc.warnings
        );
    }
    assert!(
        !doc.warnings
            .iter()
            .any(|w| w.contains("unauthorized_caller")),
        "no gate warnings with a registered operator: {:?}",
        doc.warnings
    );
    println!(
        "gate test OK: {} positions accounting-sourced, NAV = {} {}",
        doc.positions.len(),
        doc.nav.amount,
        doc.nav.currency
    );
}
