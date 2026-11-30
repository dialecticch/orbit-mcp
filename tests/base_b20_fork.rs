//! Explicit local-fork acceptance using the supplied zero-value route artifact.
//! No transaction is sent to the upstream RPC; all writes use Orbit's local fork.
#![cfg(feature = "write")]

use alloy::{
    node_bindings::Anvil,
    primitives::{Address, U256},
    providers::{Provider, ProviderBuilder},
};
use orbit_mcp::{
    owner_tx::{TxBuilderBatch, sim::SafeForkSession},
    settings::Settings,
    writes::ForkManager,
};

alloy::sol! { #[sol(rpc)] interface LocalSafe {
    function nonce() external view returns (uint256);
    function approveHash(bytes32 hashToApprove) external;
} }

#[tokio::test]
#[ignore = "requires pinned Base Anvil, public archive RPC and exact route artifact"]
async fn supplied_b20_routes_execute_through_kit_fork_and_match_poststate() {
    let binary = std::env::var("BASE_ANVIL_TEST_BINARY").expect("Base Anvil binary");
    let artifact = std::env::var("BASE_B20_TEST_ARTIFACT").expect("route artifact");
    let rpc = std::env::var("BASE_B20_TEST_RPC").expect("read-only fork upstream");
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(artifact).unwrap()).unwrap();
    let batch: TxBuilderBatch = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(batch.chain_id(), "8453");
    assert_eq!(batch.len(), 13);
    assert!(batch.transactions().iter().all(|tx| tx.value == "0"));
    let safe: Address = raw["meta"]["createdFromSafeAddress"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    // Pin the upstream to the reported block; the warm child can reset only
    // against this disposable parent, never against changing production state.
    let parent = Anvil::at(&binary)
        .fork(rpc)
        .timeout(120_000)
        .args([
            "--base",
            "--hardfork",
            "osaka",
            "--fork-block-number",
            "51122083",
            "--timeout",
            "120000",
        ])
        .try_spawn()
        .unwrap();
    let mut settings: Settings = toml::from_str("").unwrap();
    settings.fork.base_anvil_path = Some(binary.into());
    settings
        .fork
        .source_rpc_urls
        .insert("base".into(), parent.endpoint());
    let forks = ForkManager::new();
    let session = SafeForkSession::acquire(&settings, &forks, "base", safe)
        .await
        .unwrap();
    let provider = ProviderBuilder::new().connect_http(session.url().parse().unwrap());
    assert_eq!(provider.get_chain_id().await.unwrap(), 8453);
    let before = session.checkpoint().await.unwrap();
    assert_eq!(session.apply(&batch, 0).await.unwrap(), 13);
    for tx in raw["transactions"].as_array().unwrap() {
        let params = &tx["contractInputsValues"];
        let token: Address = params["token"].as_str().unwrap().parse().unwrap();
        let module: Address = tx["to"].as_str().unwrap().parse().unwrap();
        assert_eq!(
            orbit_mcp::chain::module::IERC20::new(token, &provider)
                .decimals()
                .call()
                .await
                .unwrap(),
            8
        );
        let oracle = orbit_mcp::chain::module::IOracleRegistry::new(module, &provider);
        assert!(oracle.isFeedRouteRegistered(token).call().await.unwrap());
        let route = oracle.getFeedRoute(token).call().await.unwrap();
        assert_eq!(
            route.feed1,
            params["feed1"]
                .as_str()
                .unwrap()
                .parse::<Address>()
                .unwrap()
        );
        assert_eq!(
            route.feed2,
            params["feed2"]
                .as_str()
                .unwrap()
                .parse::<Address>()
                .unwrap()
        );
        for (feed, field) in [(route.feed1, "maxAge1"), (route.feed2, "maxAge2")] {
            if !feed.is_zero() {
                assert_eq!(
                    oracle.getFeedStaleThreshold(feed).call().await.unwrap(),
                    params[field].as_str().unwrap().parse::<U256>().unwrap()
                );
            }
        }
    }
    session.revert_to(before).await;
    // Also execute the exact calls atomically through the real Safe and Orbit's
    // shared MultiSend encoder. Safe-owner impersonation and approveHash happen
    // only on the disposable fork; no owner keys or signing bypass are used.
    use orbit_mcp::onboard::batch_show::{BatchPreimage, ShownCall, digest, safe_tx};
    let safe_contract = orbit_mcp::chain::module::ISafe::new(safe, &provider);
    let local_safe = LocalSafe::new(safe, &provider);
    let mut owners = safe_contract.getOwners().call().await.unwrap();
    owners.sort();
    let threshold: usize = safe_contract
        .getThreshold()
        .call()
        .await
        .unwrap()
        .try_into()
        .unwrap();
    assert!(threshold > 0 && threshold <= owners.len());
    let preimage = BatchPreimage {
        safe,
        chain_id: 8453,
        nonce: local_safe.nonce().call().await.unwrap().try_into().unwrap(),
        calls: batch
            .transactions()
            .iter()
            .map(|tx| ShownCall {
                value: alloy::primitives::U256::ZERO,
                to: tx.to.parse().unwrap(),
                data: tx.data.clone(),
            })
            .collect(),
        value_route: false,
    };
    let hash = digest(&preimage).unwrap();
    let mut signatures = Vec::new();
    for owner in owners.iter().take(threshold) {
        provider
            .raw_request::<_, serde_json::Value>("anvil_impersonateAccount".into(), (*owner,))
            .await
            .unwrap();
        provider
            .raw_request::<_, serde_json::Value>(
                "anvil_setBalance".into(),
                (*owner, U256::from(10u64).pow(U256::from(19))),
            )
            .await
            .unwrap();
        assert!(
            local_safe
                .approveHash(hash)
                .from(*owner)
                .send()
                .await
                .unwrap()
                .get_receipt()
                .await
                .unwrap()
                .status()
        );
        signatures.extend_from_slice(&[0; 12]);
        signatures.extend_from_slice(owner.as_slice());
        signatures.extend_from_slice(&[0; 32]);
        signatures.push(1);
    }
    let tx = safe_tx(&preimage).unwrap();
    let receipt = safe_contract
        .execTransaction(
            tx.to,
            tx.value,
            tx.data,
            tx.operation,
            tx.safeTxGas,
            tx.baseGas,
            tx.gasPrice,
            tx.gasToken,
            tx.refundReceiver,
            signatures.into(),
        )
        .from(owners[0])
        .send()
        .await
        .unwrap()
        .get_receipt()
        .await
        .unwrap();
    assert!(receipt.status(), "atomic Safe execution failed");
    assert_eq!(
        local_safe.nonce().call().await.unwrap(),
        U256::from(preimage.nonce + 1)
    );
    for tx in raw["transactions"].as_array().unwrap() {
        let params = &tx["contractInputsValues"];
        let oracle = orbit_mcp::chain::module::IOracleRegistry::new(
            tx["to"].as_str().unwrap().parse().unwrap(),
            &provider,
        );
        let route = oracle
            .getFeedRoute(params["token"].as_str().unwrap().parse().unwrap())
            .call()
            .await
            .unwrap();
        assert_eq!(
            route.feed1,
            params["feed1"]
                .as_str()
                .unwrap()
                .parse::<Address>()
                .unwrap()
        );
        assert_eq!(
            route.feed2,
            params["feed2"]
                .as_str()
                .unwrap()
                .parse::<Address>()
                .unwrap()
        );
    }
    for owner in owners.iter().take(threshold) {
        provider
            .raw_request::<_, serde_json::Value>("anvil_stopImpersonatingAccount".into(), (*owner,))
            .await
            .unwrap();
    }
    session.teardown().await;
}
