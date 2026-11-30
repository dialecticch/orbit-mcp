//! An upgraded install's next network is priced with the handover the agent sends,
//! whether the Safe is still to be created, already created but still the agent's
//! key's, or the network's wallets aren't recorded yet.
use super::*;
use alloy::primitives::Address;
use axum::{Json, Router, routing::post};
use serde_json::{Value, json};

const OPERATOR: Address = Address::repeat_byte(0x0A);
const PRICE: u128 = 1_000;

fn creation_code() -> Vec<u8> {
    alloy::hex::decode(
        include_str!("../../tests/fixtures/safe_proxy_creation_code_1_4_1.hex").trim(),
    )
    .unwrap()
}

/// A mainnet endpoint: the creation estimate reverts when a Safe is there;
/// the factory answers with its real creation code; the Safe there (if any)
/// is owned by `owners`.
async fn mainnet(safe_there: Option<Vec<Address>>) -> crate::chain::Providers {
    let app = Router::new().route(
        "/",
        post(move |Json(req): Json<Value>| {
            let safe_there = safe_there.clone();
            async move {
                let id = req["id"].clone();
                let ok = |r: Value| Json(json!({"jsonrpc":"2.0","id":id,"result":r}));
                match req["method"].as_str().unwrap_or("") {
                    "eth_chainId" => ok(json!("0x1")),
                    "eth_estimateGas" if safe_there.is_some() => Json(json!({"jsonrpc":"2.0",
                        "id":req["id"],"error":{"code":3,"message":"execution reverted"}})),
                    "eth_estimateGas" => ok(json!("0x5208")),
                    "eth_getCode" => ok(json!(if safe_there.is_some() { "0x6080" } else { "0x" })),
                    "eth_call" => {
                        let input = req["params"][0]["input"]
                            .as_str()
                            .or_else(|| req["params"][0]["data"].as_str())
                            .unwrap_or("0x");
                        let out = if input.starts_with("0x53e5d935") {
                            alloy::sol_types::SolValue::abi_encode(&alloy::primitives::Bytes::from(
                                creation_code(),
                            ))
                        } else {
                            alloy::sol_types::SolValue::abi_encode(
                                &safe_there.clone().unwrap_or_default(),
                            )
                        };
                        ok(json!(format!("0x{}", alloy::hex::encode(out))))
                    }
                    other => panic!("unexpected {other}"),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let settings: crate::settings::Settings =
        serde_json::from_value(json!({"rpc_urls":{"mainnet":url},"safes":{}})).unwrap();
    crate::chain::Providers::from_settings(&settings)
        .await
        .unwrap()
}

fn upgraded(seed: super::super::deploy::SafeSeed) -> super::super::deploy::SafeSeed {
    let legacy = super::super::deploy::legacy_operator_safe(&creation_code(), OPERATOR);
    seed.with_earlier_safes([legacy])
}

fn budget(gas: u64) -> DeploymentFee {
    DeploymentFee::Priced(U256::from(gas) * U256::from(PRICE * 2))
}

/// The Safe is there but still the agent's key's: the handover alone is priced.
#[tokio::test]
async fn an_earlier_release_safe_still_the_agents_is_priced_with_its_handover() {
    let p = mainnet(Some(vec![OPERATOR])).await;
    let seed = upgraded(
        super::super::deploy::SafeSeed::new(vec![Address::repeat_byte(0x0B)], 1, OPERATOR).unwrap(),
    );
    let fee = first_deployment_fee(p.get("mainnet").unwrap(), &seed, 1, PRICE)
        .await
        .unwrap();
    assert_eq!(fee, budget(EARLIER_RELEASE_HANDOVER_GAS));
    // Handed over: nothing more to price.
    let p = mainnet(Some(vec![Address::repeat_byte(0x0B)])).await;
    assert_eq!(
        first_deployment_fee(p.get("mainnet").unwrap(), &seed, 1, PRICE)
            .await
            .unwrap(),
        DeploymentFee::AlreadyDeployed
    );
}

/// Before the network's wallets are recorded, the stand-in is priced as
/// the creation it will be, plus the handover.
#[tokio::test]
async fn an_upgraded_installs_next_network_is_priced_before_its_wallets_are_recorded() {
    let p = mainnet(None).await;
    let seed = upgraded(super::super::deploy::SafeSeed::fee_stand_in(OPERATOR));
    assert!(seed.continues_earlier_release(&creation_code()));
    assert_eq!(
        first_deployment_fee(p.get("mainnet").unwrap(), &seed, 1, PRICE)
            .await
            .unwrap(),
        budget(21_000 + EARLIER_RELEASE_HANDOVER_GAS)
    );
    // A fresh install's stand-in carries no handover.
    let fresh = super::super::deploy::SafeSeed::fee_stand_in(OPERATOR);
    assert_eq!(
        first_deployment_fee(p.get("mainnet").unwrap(), &fresh, 1, PRICE)
            .await
            .unwrap(),
        budget(21_000)
    );
}
