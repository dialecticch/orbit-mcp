//! Read-only, block-pinned checks for signed CCTP deployment facts. The checks live in
//! `makinax::ext::bridges::metadata_rpc` (over its neutral `CctpRoute`); these wrappers take this
//! product's signed [`Route`]/[`Deployment`], validate it as a package fact first, and restore
//! this product's wording for the two refusals whose neutral text differs (matched on makinax's
//! exported constants).

use alloy::primitives::{Address, U256};

pub use makinax::ext::bridges::metadata_rpc::{
    ICctpEncoderFacts, ITokenMessengerFacts, ITokenMinterFacts,
};

use super::cctp::{CctpDeployment, CctpRoute};
use super::metadata::{Deployment, Route};
use crate::chain::RootProvider;
use crate::{Error, Result};

/// This product's wording for those refusals.
const RPC_CHAIN_DIFFERS: &str = "CCTP deployment: RPC chain differs from signed deployment";
const MODULE_REGISTRY_DIFFERS: &str =
    "CCTP deployment: module registry differs from signed deployment";

fn refusal(message: impl Into<String>) -> Error {
    Error::InvalidParams(format!("CCTP deployment: {}", message.into()))
}

fn restore(e: makinax::ext::Error) -> Error {
    use makinax::ext::bridges::metadata_rpc as m;
    match e {
        makinax::ext::Error::InvalidParams(msg) if msg == m::RPC_CHAIN_DIFFERS => {
            Error::InvalidParams(RPC_CHAIN_DIFFERS.into())
        }
        makinax::ext::Error::InvalidParams(msg) if msg == m::MODULE_REGISTRY_DIFFERS => {
            Error::InvalidParams(MODULE_REGISTRY_DIFFERS.into())
        }
        other => other.into(),
    }
}

pub async fn verify_endpoint(
    provider: &RootProvider,
    chain: u64,
    deployment: &Deployment,
) -> Result<u64> {
    makinax::ext::bridges::metadata_rpc::verify_endpoint(
        provider,
        chain,
        &CctpDeployment::from(deployment),
    )
    .await
    .map_err(restore)
}

/// Claim recovery needs the destination Circle deployment, not a still-enabled source encoder.
pub async fn verify_destination(destination: &RootProvider, route: &Route) -> Result<u64> {
    route.validate().map_err(refusal)?;
    makinax::ext::bridges::metadata_rpc::verify_destination(destination, &CctpRoute::from(route))
        .await
        .map_err(restore)
}

pub async fn verify_route(
    source: &RootProvider,
    destination: &RootProvider,
    module: Option<Address>,
    route: &Route,
) -> Result<(u64, u64)> {
    route.validate().map_err(refusal)?;
    makinax::ext::bridges::metadata_rpc::verify_route(
        source,
        destination,
        module,
        &CctpRoute::from(route),
    )
    .await
    .map_err(restore)
}

/// The registry may point to an upgraded encoder. Validate what it actually builds.
pub async fn verify_encoding(
    source: &RootProvider,
    block: u64,
    route: &Route,
    recipient: Address,
    amount: U256,
    minimum: U256,
) -> Result<()> {
    makinax::ext::bridges::metadata_rpc::verify_encoding(
        source,
        block,
        &CctpRoute::from(route),
        recipient,
        amount,
        minimum,
    )
    .await
    .map_err(restore)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::{
        primitives::{B256, Bytes},
        providers::{Provider, ProviderBuilder},
        sol_types::{SolCall, SolValue},
        transports::mock::Asserter,
    };
    use makinax::ext::bridges::metadata_rpc::ITokenMessengerFacts;
    fn routes() -> Vec<Route> {
        let v: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cctp-six-paths.unsigned.json"
        ))
        .unwrap();
        let c: super::super::metadata::BridgeConfiguration =
            serde_json::from_value(v["bridge_configuration"].clone()).unwrap();
        c.paths
            .iter()
            .map(|p| c.route(p.from_chain, p.to_chain).unwrap())
            .collect()
    }
    fn endpoint(chain: u64, d: &Deployment) -> Vec<String> {
        vec![
            format!("0x{chain:x}"),
            "0x2a".into(),
            "0x01".into(),
            "0x01".into(),
            "0x01".into(),
            word(U256::from(d.domain)),
            word(U256::from(1)),
            word(d.message_transmitter),
            word(U256::from(6)),
        ]
    }
    fn word(v: impl SolValue) -> String {
        alloy::hex::encode_prefixed(v.abi_encode())
    }
    fn provider(responses: &[String]) -> RootProvider {
        let a = Asserter::new();
        for response in responses {
            a.push_success(response);
        }
        ProviderBuilder::new().connect_mocked_client(a).erased()
    }
    fn answers(r: &Route) -> (Vec<String>, Vec<String>) {
        let mut src = endpoint(r.from_chain, &r.source);
        src.extend([
            word(r.source.registry),
            word(r.source.encoder),
            word(r.source.token_messenger),
            word(U256::from(r.destination.domain)),
            word(r.destination.token_messenger.into_word()),
        ]);
        let mut dst = endpoint(r.to_chain, &r.destination);
        dst.extend([
            word(r.source.token_messenger.into_word()),
            word(Address::repeat_byte(0x77)),
            word(r.destination.usdc),
        ]);
        (src, dst)
    }
    #[tokio::test]
    async fn six_routes_accept_matching_rpc_facts_and_refuse_each_mismatch() {
        // Synthetic RPC fixtures exercise the real verifier, not chain deployment proof.
        for route in routes() {
            let (src, dst) = answers(&route);
            assert_eq!(
                verify_route(
                    &provider(&src),
                    &provider(&dst),
                    Some(Address::repeat_byte(9)),
                    &route
                )
                .await
                .unwrap(),
                (42, 42)
            );
            for source in [true, false] {
                let original = if source { &src } else { &dst };
                for i in 0..original.len() {
                    if i == 1 || (!source && i == 10) {
                        continue;
                    } // Any readable block height is valid.
                    let mut bad = original.clone();
                    bad[i] = match i {
                        0 => "0xffff".into(),
                        2..=4 => "0x".into(),
                        _ => word(U256::MAX),
                    };
                    let (s, d) = if source { (&bad, &dst) } else { (&src, &bad) };
                    assert!(
                        verify_route(
                            &provider(s),
                            &provider(d),
                            Some(Address::repeat_byte(9)),
                            &route
                        )
                        .await
                        .is_err(),
                        "chain {} source {source} response {i}",
                        route.from_chain
                    );
                }
            }
            // Claim recovery is independent of source registry/encoder availability.
            assert_eq!(
                verify_destination(&provider(&dst), &route).await.unwrap(),
                42
            );
        }
    }
    #[tokio::test]
    async fn encoder_calldata_is_checked_for_all_six_routes() {
        for route in routes() {
            let recipient = Address::repeat_byte(0x33);
            let amount = U256::from(5_000_000);
            let minimum = U256::from(4_950_000);
            let call = ITokenMessengerFacts::depositForBurnWithHookCall {
                amount,
                destinationDomain: route.destination.domain,
                mintRecipient: recipient.into_word(),
                burnToken: route.source.usdc,
                destinationCaller: B256::ZERO,
                maxFee: amount - minimum,
                minFinalityThreshold: 2000,
                hookData: alloy::hex::decode(
                    "636374702d666f72776172640000000000000000000000000000000000000000",
                )
                .unwrap()
                .into(),
            }
            .abi_encode();
            let response = |target, spender, value, data: Vec<u8>| {
                alloy::hex::encode_prefixed(
                    (target, spender, value, Bytes::from(data)).abi_encode_params(),
                )
            };
            let good = response(
                route.source.token_messenger,
                route.source.token_messenger,
                U256::ZERO,
                call.clone(),
            );
            assert!(
                verify_encoding(&provider(&[good]), 42, &route, recipient, amount, minimum)
                    .await
                    .is_ok()
            );
            for field in 0..4 {
                let mut data = call.clone();
                if field == 3 {
                    data[4] ^= 1;
                }
                let bad = response(
                    if field == 0 {
                        Address::ZERO
                    } else {
                        route.source.token_messenger
                    },
                    if field == 1 {
                        Address::ZERO
                    } else {
                        route.source.token_messenger
                    },
                    if field == 2 {
                        U256::from(1)
                    } else {
                        U256::ZERO
                    },
                    data,
                );
                assert!(
                    verify_encoding(&provider(&[bad]), 42, &route, recipient, amount, minimum)
                        .await
                        .is_err()
                );
            }
        }
    }
}

#[cfg(test)]
mod wording_tests {
    use super::*;
    use alloy::{
        providers::{Provider, ProviderBuilder},
        transports::mock::Asserter,
    };

    /// The two refusals makinax words neutrally keep this product's exact text.
    #[tokio::test]
    async fn the_signed_deployment_wording_is_restored() {
        let v: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cctp-six-paths.unsigned.json"
        ))
        .unwrap();
        let c: super::super::metadata::BridgeConfiguration =
            serde_json::from_value(v["bridge_configuration"].clone()).unwrap();
        let p = &c.paths[0];
        let route = c.route(p.from_chain, p.to_chain).unwrap();
        let a = Asserter::new();
        a.push_success(&"0xffff");
        let provider = ProviderBuilder::new().connect_mocked_client(a).erased();
        let e = verify_endpoint(&provider, route.from_chain, &route.source)
            .await
            .unwrap_err();
        assert_eq!(
            e.to_string(),
            Error::InvalidParams(
                "CCTP deployment: RPC chain differs from signed deployment".into()
            )
            .to_string()
        );
        assert_eq!(
            restore(makinax::ext::Error::InvalidParams(
                makinax::ext::bridges::metadata_rpc::MODULE_REGISTRY_DIFFERS.into()
            ))
            .to_string(),
            Error::InvalidParams(
                "CCTP deployment: module registry differs from signed deployment".into()
            )
            .to_string()
        );
    }
}
