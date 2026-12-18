//! Fork harness: skip the Safe tx-service (proposer POST and propose-batch).
//!
//! The Safe is created owned by the owner's wallets, so there is no handover;
//! the generated onboarding batch (which also creates the module) is applied as
//! the Safe.
//!
//! A fork-only Safe is never indexed (`GET /v1/safes/{addr}/` returns 404), a
//! harness limit rather than a product halt. Optional: apply a generated
//! onboarding Tx-Builder JSON as the Safe (`ORBIT_FORK_ONBOARDING_BATCH`), the
//! same impersonation `e2e_onboarding` uses instead of the propose API.
//!
//! Pre-release entry (isolated HOME, dead tx-service, both walks):
//!   ./scripts/prerelease-corridor.sh

#![cfg(feature = "write")]

use alloy::network::EthereumWallet;
use alloy::primitives::{Address, U256};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::signers::local::PrivateKeySigner;

use orbit_mcp::onboard::deploy::SafeSeed;
use orbit_mcp::onboard::executor::perform_safe_deployment;

#[allow(clippy::too_many_arguments)]
mod abi {
    alloy::sol! {
    #[sol(rpc)]
    #[allow(missing_docs)]
    interface ISafe {
        function getOwners() external view returns (address[]);
        function getThreshold() external view returns (uint256);
        function execTransaction(
            address to, uint256 value, bytes data, uint8 operation,
            uint256 safeTxGas, uint256 baseGas, uint256 gasPrice,
            address gasToken, address refundReceiver, bytes signatures
        ) external returns (bool);
    }
    }
}
use abi::ISafe;

fn fork_rpc() -> String {
    std::env::var("ORBIT_E2E_RPC_BASE")
        .or_else(|_| std::env::var("ORBIT_FORK_RPC"))
        .unwrap_or_else(|_| "https://base.gateway.tenderly.co".into())
}

async fn impersonated_exec(url: &str, from: Address, to: Address, data: Vec<u8>) {
    let client = reqwest::Client::new();
    let post = |method: &str, params: serde_json::Value| {
        client
            .post(url)
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
            .send()
    };
    post(
        "anvil_impersonateAccount",
        serde_json::json!([format!("{from:?}")]),
    )
    .await
    .expect("impersonate http");
    post(
        "anvil_setBalance",
        serde_json::json!([format!("{from:?}"), "0x8AC7230489E80000"]),
    )
    .await
    .expect("setBalance");
    let body: serde_json::Value = post(
        "eth_sendTransaction",
        serde_json::json!([{
            "from": format!("{from:?}"),
            "to": format!("{to:?}"),
            "data": format!("0x{}", alloy::primitives::hex::encode(&data)),
            "gas": "0x200000",
        }]),
    )
    .await
    .expect("send")
    .json()
    .await
    .expect("send json");
    assert!(
        body.get("error").is_none(),
        "impersonated send failed: {body}"
    );
    let hash = body["result"].as_str().expect("tx hash");
    let _ = post("anvil_mine", serde_json::json!(["0x10"])).await;
    let receipt: serde_json::Value = post("eth_getTransactionReceipt", serde_json::json!([hash]))
        .await
        .expect("receipt http")
        .json()
        .await
        .expect("receipt json");
    if receipt.get("error").is_some() {
        eprintln!("  receipt RPC failed; caller confirms on chain");
        return;
    }
    if let Some(status) = receipt["result"]["status"].as_str() {
        assert_eq!(status, "0x1", "transaction reverted: {receipt}");
    }
}

async fn apply_tx_builder_batch(url: &str, safe: Address, txs: &[serde_json::Value]) {
    for t in txs {
        let to: Address = t["to"].as_str().expect("to").parse().expect("to addr");
        let data = alloy::primitives::hex::decode(
            t["data"].as_str().expect("data").trim_start_matches("0x"),
        )
        .expect("hex data");
        impersonated_exec(url, safe, to, data).await;
    }
}

/// A fresh Safe owned by the owner's wallets on a Base fork, no tx-service.
#[tokio::test]
#[ignore = "spawns an anvil fork of Base"]
async fn skip_tx_service_and_create_the_safe_owned_by_the_wallets_on_anvil() {
    let anvil = alloy::node_bindings::Anvil::new()
        .fork(fork_rpc())
        .try_spawn()
        .expect("anvil spawn");
    let url = anvil.endpoint();
    let key = PrivateKeySigner::random();
    let operator = key.address();
    let signers: Vec<Address> = (0..2)
        .map(|_| PrivateKeySigner::random().address())
        .collect();

    let reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
        .connect_http(url.parse().expect("endpoint"))
        .erased();
    let signed = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(key))
        .connect_http(url.parse().expect("endpoint"))
        .erased();
    signed
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (operator, U256::from(10u64).pow(U256::from(20u64))),
        )
        .await
        .expect("fund");

    let chain_id = reader.get_chain_id().await.expect("chain id");
    assert_eq!(
        chain_id, 8453,
        "fork must keep Base chain id, got {chain_id}"
    );

    let seed = SafeSeed::new(signers.clone(), 1, operator).expect("a valid owner set");
    let receipt = perform_safe_deployment(&signed, &reader, "base", &seed, &[])
        .await
        .expect("safe");
    let safe = receipt.actual.expect("safe addr");

    let safe_c = ISafe::ISafeInstance::new(safe, &reader);
    let owners = safe_c.getOwners().call().await.expect("getOwners");
    let threshold = safe_c.getThreshold().call().await.expect("threshold");
    assert!(
        !owners.contains(&operator),
        "operator still an owner: {owners:?}"
    );
    for s in &signers {
        assert!(owners.contains(s), "missing signer {s}");
    }
    assert_eq!(threshold, U256::from(1u64));
    eprintln!(
        "  Safe owned by the wallets from creation (no tx-service). safe={safe} owners={owners:?}"
    );

    if let Ok(path) = std::env::var("ORBIT_FORK_ONBOARDING_BATCH") {
        let raw = std::fs::read_to_string(&path).expect("batch json");
        let v: serde_json::Value = serde_json::from_str(&raw).expect("json");
        let batch_safe: Address = v["safe"]
            .as_str()
            .or_else(|| v["tx_builder_json"]["meta"]["createdFromSafeAddress"].as_str())
            .unwrap_or(&format!("{safe:?}"))
            .parse()
            .expect("safe addr");
        let txs = v
            .get("tx_builder_json")
            .and_then(|b| b.get("transactions"))
            .or_else(|| v.get("transactions"))
            .and_then(|t| t.as_array())
            .expect("transactions");
        apply_tx_builder_batch(&url, batch_safe, txs).await;
        eprintln!("  onboarding batch applied as the Safe (impersonated, no propose API)");
    }
}
