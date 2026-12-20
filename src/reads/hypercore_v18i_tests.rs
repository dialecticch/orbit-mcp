//! Core USDC linking: the HyperEVM contract Core links to USDC (token 0) reverts on `decimals()`,
//! so Hyperliquid's own token metadata (`spotMeta`, from the same Info answer the prices use)
//! supplies the decimals; without it the value stays partial. Runs `enrich` and `core_sleeves` end
//! to end against a local HyperEVM node.
use super::super::hypercore_account::{AccountIdentity, AccountKind, Observation, parse_account};
use super::super::hypercore_evm::{EvmScope, enrich};
use super::super::hypercore_prices::{SpotPrices, test_market};
use super::*;
use crate::chain::module::{IERC20, IMakinaXModule, IOracleRegistry};
use alloy::{
    primitives::{B256, Bytes, U256, address},
    providers::{Provider, ProviderBuilder},
    sol_types::{SolCall, SolValue},
};

const SAFE: &str = "0x2222222222222222222222222222222222222222";
const USDC_LINK: Address = address!("6b9e773128f453f5c2c60935ee2de2cbc5390a24");
const TOKEN_INFO: Address = address!("000000000000000000000000000000000000080c");

/// How the linked contract answers `decimals()`.
#[derive(Clone, Copy)]
enum Decimals {
    /// The live shape: the node answers "execution reverted".
    Reverts,
    /// The node is busy and never reaches the contract.
    Busy,
}

/// Which blocks a node serves the token-info precompile at.
#[derive(Clone, Copy)]
enum TokenInfoAt {
    /// rpc.hyperliquid.xyz/evm: any block, the pinned one included.
    AnyBlock,
    /// Only at `latest`; pinned, "out of gas: gas exhausted during precompiled contract execution".
    LatestOnly,
    /// Never.
    Never,
}

fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis().max(0) as u64
}

/// Hyperliquid's spotMeta with the live decimals for USDC (token 0) and HYPE.
fn market() -> Value {
    let mut market = test_market();
    market[0]["tokens"][0]["weiDecimals"] = json!(8);
    market[0]["tokens"][0]["szDecimals"] = json!(8);
    market[0]["tokens"][0]["evmContract"] =
        json!({"address": USDC_LINK, "evm_extra_wei_decimals": -2});
    market[0]["tokens"][1]["weiDecimals"] = json!(8);
    market[0]["tokens"][1]["szDecimals"] = json!(2);
    market[0]["tokens"][1]["evmContract"] = Value::Null;
    market
}

/// The captured live token-info precompile answer for token 0 (USDC).
fn usdc_token_info() -> Bytes {
    let captured: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/hypercore-usdc-token-info.json"
    ))
    .unwrap();
    captured["response"].as_str().unwrap().parse().unwrap()
}

fn selector(input: &str, sel: [u8; 4]) -> bool {
    input.starts_with(&format!("0x{}", alloy::primitives::hex::encode(sel)))
}

/// A HyperEVM node at a fresh block: the module oracle prices the linked
/// USDC at $1, the linked contract answers `decimals()` as `decimals`, and
/// the token-info precompile answers at the blocks `info` says.
async fn node(decimals: Decimals, info: TokenInfoAt) -> (String, tokio::task::JoinHandle<()>) {
    use axum::{Json, Router, routing::post};
    let mut block = alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
    block.header.inner.number = 100;
    block.header.inner.timestamp = now_ms() / 1000;
    block.header.hash = B256::repeat_byte(7);
    let app = Router::new().route(
        "/",
        post(move |Json(req): Json<Value>| {
            let block = block.clone();
            async move {
                let ok = |r: Value| Json(json!({"jsonrpc":"2.0","id":req["id"],"result":r}));
                let err = |code: i64, message: &str| {
                    Json(json!({"jsonrpc":"2.0","id":req["id"],
                        "error":{"code":code,"message":message}}))
                };
                match req["method"].as_str().unwrap() {
                    "eth_chainId" => ok(json!("0x3e7")),
                    "eth_blockNumber" => ok(json!("0x64")),
                    "eth_getBlockByNumber" => ok(json!(block)),
                    "eth_getCode" => ok(json!("0x6000")),
                    "eth_call" => {
                        let call = &req["params"][0];
                        let input = call
                            .get("input")
                            .or_else(|| call.get("data"))
                            .and_then(Value::as_str)
                            .unwrap()
                            .to_owned();
                        if call["to"] == json!(TOKEN_INFO) {
                            assert_eq!(input.trim_start_matches("0x").trim_start_matches('0'), "");
                            let latest = matches!(
                                req["params"].get(1).and_then(Value::as_str),
                                None | Some("latest")
                            );
                            match (info, latest) {
                                (TokenInfoAt::AnyBlock, _) | (TokenInfoAt::LatestOnly, true) => {
                                    ok(json!(usdc_token_info()))
                                }
                                _ => err(
                                    -32003,
                                    "out of gas: gas exhausted during precompiled contract \
                                     execution: 50000000",
                                ),
                            }
                        } else if selector(&input, IERC20::decimalsCall::SELECTOR) {
                            match decimals {
                                Decimals::Reverts => err(3, "execution reverted"),
                                Decimals::Busy => err(-32005, "request rate exceeded"),
                            }
                        } else if selector(&input, IMakinaXModule::accountingCurrencyCall::SELECTOR)
                        {
                            ok(json!(Bytes::from(Address::ZERO.abi_encode())))
                        } else if selector(
                            &input,
                            IOracleRegistry::isFeedRouteRegisteredCall::SELECTOR,
                        ) {
                            ok(json!(Bytes::from(true.abi_encode())))
                        } else if selector(&input, IOracleRegistry::getReferencePriceCall::SELECTOR)
                        {
                            ok(json!(Bytes::from(
                                U256::from(1_000_000_000_000_000_000u64).abi_encode()
                            )))
                        } else {
                            panic!("unexpected call {input}")
                        }
                    }
                    other => panic!("unexpected read {other}"),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}"), server)
}

/// Orbit's HyperEVM scope: `primary` as the provider, then every configured
/// endpoint, the primary first (as `evm_scope_for` lists them).
fn scope(primary: &str, endpoints: Vec<String>) -> EvmScope {
    EvmScope {
        provider: ProviderBuilder::new()
            .connect_http(primary.parse().unwrap())
            .erased(),
        module: Address::repeat_byte(2),
        endpoints,
        state_dir: None,
        quote_ref: Ok(None),
    }
}

async fn read(spot_meta: Option<&Value>, decimals: Decimals) -> (ManagedCore, CoreSleeves) {
    read_on(spot_meta, decimals, TokenInfoAt::AnyBlock, None).await
}

/// A Safe with about $5 USDC spot and $15 USDC perp margin, no positions, read fresh from Info,
/// valued with `spot_meta` as Info's `spotMetaAndAssetCtxs` answer (`None` when it couldn't be
/// read).
async fn read_on(
    spot_meta: Option<&Value>,
    decimals: Decimals,
    info: TokenInfoAt,
    second: Option<TokenInfoAt>,
) -> (ManagedCore, CoreSleeves) {
    let now = now_ms();
    let at = now - 500;
    let mode = json!("default");
    let spot = json!({"balances":[{"coin":"USDC","token":0,"total":"5.0","hold":"0"}]});
    let perps = json!({"time": at, "marginSummary": {"accountValue": "15.00"},
        "withdrawable": "15.00", "assetPositions": []});
    let obs = |body| Observation {
        queried_account: SAFE,
        observed_at_ms: at,
        body,
    };
    let mut account = parse_account(
        AccountIdentity::configured(SAFE, AccountKind::Master).unwrap(),
        Some(&obs(&mode)),
        Some(&obs(&spot)),
        Some(&obs(&perps)),
        now,
        60_000,
    );
    let prices = SpotPrices::parse(spot_meta, at, now);
    prices.apply(&mut account);
    let mut core = ManagedCore {
        price_source: None,
        safe: "hyperevm-safe".into(),
        safe_address: Address::repeat_byte(2),
        chain_id: 999,
        source: super::info_default(),
        ownership_basis: "configured",
        accounts: vec![account],
        transfer_observations: vec![],
        forwarder_escrow: None,
        issues: vec![],
        token_issues: vec![],
    };
    let (primary, server) = node(decimals, info).await;
    let mut endpoints = vec![primary.clone()];
    let mut servers = vec![server];
    if let Some(second) = second {
        let (url, server) = node(decimals, second).await;
        endpoints.push(url);
        servers.push(server);
    }
    enrich(&mut core, Some(scope(&primary, endpoints)), &prices).await;
    servers.iter().for_each(|s| s.abort());
    let sleeves = core_sleeves(std::slice::from_ref(&core), now_ms());
    (core, sleeves)
}

const USDC_NOTE: &str = "USDC on Hyperliquid has a balance, but Orbit couldn't confirm its \
                         token details, so the value is partial.";
const UNREACHED_NOTE: &str = "USDC on Hyperliquid has a balance, but Orbit couldn't reach \
                              Hyperliquid's on-chain record of it just now, so the value is \
                              partial.";

#[tokio::test]
async fn held_usdc_whose_linked_contract_reverts_takes_decimals_from_spot_meta_and_is_not_partial()
{
    let (core, sleeves) = read(Some(&market()), Decimals::Reverts).await;
    assert!(core.issues.is_empty(), "{:?}", core.issues);
    assert!(core.token_issues.is_empty(), "{:?}", core.token_issues);
    let row = &core.accounts[0].spot.rows[0];
    let link = row.evm_link.as_ref().expect("USDC links");
    assert_eq!(link.core_token, 0);
    assert_eq!(link.contract, Some(USDC_LINK));
    // weiDecimals 8, evm_extra_wei_decimals -2: both from spotMeta, and both agreeing with the
    // token-info precompile.
    assert_eq!((link.core_decimals, link.evm_decimals), (8, 6));
    assert_eq!(
        link.status,
        "verified_identity_decimals_from_core_metadata_not_fungibility"
    );
    // The USDC pairing: the quote is priced through that same link.
    let quote = core.accounts[0].quote_usd.as_ref().expect("quote");
    assert_eq!(quote.basis, "core_linked_contract");
    assert_eq!(quote.quote_contract, USDC_LINK);
    // Spot and perp margin are both counted; nothing is partial.
    assert_eq!(row.value_usd.as_deref(), Some("5"));
    assert!(!sleeves.partial, "{:?}", sleeves.notes);
    assert!(sleeves.notes.is_empty(), "{:?}", sleeves.notes);
    assert!(sleeves.unconfirmed_tokens.is_empty());
    assert_eq!(sleeves.spot_usd, "5.00");
    assert_eq!(sleeves.perps_equity_usd, "15.00");
}

#[tokio::test]
async fn a_busy_node_still_leaves_held_usdc_unconfirmed_and_partial() {
    let (core, sleeves) = read(Some(&market()), Decimals::Busy).await;
    assert!(core.issues.contains(&"core_linked_decimals_unavailable"));
    assert!(sleeves.partial);
    assert!(
        sleeves.notes.iter().any(|n| n == UNREACHED_NOTE),
        "{:?}",
        sleeves.notes
    );
    assert_eq!(sleeves.unconfirmed_tokens[0].coin.as_deref(), Some("USDC"));
    assert!(sleeves.unconfirmed_tokens[0].has_balance);
}

#[tokio::test]
async fn without_spot_meta_held_usdc_stays_partial_and_is_named() {
    let (core, sleeves) = read(None, Decimals::Reverts).await;
    assert!(core.accounts[0].spot.rows[0].evm_link.is_none());
    assert!(
        core.token_issues
            .iter()
            .any(|t| t.token == 0 && t.issue == "core_token_identity_unavailable")
    );
    assert!(sleeves.partial);
    assert!(
        sleeves.notes.iter().any(|n| n == USDC_NOTE),
        "{:?}",
        sleeves.notes
    );
}

#[tokio::test]
async fn usdc_missing_from_spot_meta_stays_partial_and_is_named() {
    let mut market = market();
    market[0]["tokens"].as_array_mut().unwrap().remove(0);
    let (core, sleeves) = read(Some(&market), Decimals::Reverts).await;
    assert!(core.accounts[0].spot.rows[0].evm_link.is_none());
    assert!(sleeves.partial);
    assert!(
        sleeves.notes.iter().any(|n| n == USDC_NOTE),
        "{:?}",
        sleeves.notes
    );
}

#[tokio::test]
async fn usdc_in_spot_meta_without_its_decimals_stays_partial_and_is_named() {
    for field in ["weiDecimals", "szDecimals"] {
        let mut market = market();
        market[0]["tokens"][0]
            .as_object_mut()
            .unwrap()
            .remove(field);
        let (core, sleeves) = read(Some(&market), Decimals::Reverts).await;
        assert!(core.accounts[0].spot.rows[0].evm_link.is_none(), "{field}");
        assert!(core.token_issues.iter().any(|t| t.token == 0), "{field}");
        assert!(sleeves.partial, "{field}");
        assert!(
            sleeves.notes.iter().any(|n| n == USDC_NOTE),
            "{field}: {:?}",
            sleeves.notes
        );
    }
}

/// With the failing endpoint first, the same-block failover asks the next configured endpoint, so
/// USDC is not left partial as `core_token_info_unavailable`.
#[tokio::test]
async fn a_primary_refusing_the_pinned_token_info_fails_over_at_the_same_block() {
    let (core, sleeves) = read_on(
        Some(&market()),
        Decimals::Reverts,
        TokenInfoAt::Never,
        Some(TokenInfoAt::AnyBlock),
    )
    .await;
    assert!(core.issues.is_empty(), "{:?}", core.issues);
    assert!(core.accounts[0].spot.rows[0].evm_link.is_some());
    assert!(!sleeves.partial, "{:?}", sleeves.notes);
}

/// The only endpoint answers the precompile at `latest` alone (publicnode's
/// live shape): the token's fixed metadata is read there, still checked
/// against spotMeta, and the value is complete.
#[tokio::test]
async fn token_info_served_only_at_latest_is_read_there() {
    let (core, sleeves) = read_on(
        Some(&market()),
        Decimals::Reverts,
        TokenInfoAt::LatestOnly,
        None,
    )
    .await;
    assert!(core.issues.is_empty(), "{:?}", core.issues);
    let link = core.accounts[0].spot.rows[0].evm_link.as_ref().unwrap();
    assert_eq!((link.core_decimals, link.evm_decimals), (8, 6));
    assert!(!sleeves.partial, "{:?}", sleeves.notes);
}

/// No endpoint serves the precompile at all: still partial (fail closed),
/// and the note says the record couldn't be reached, not that the details
/// are in doubt.
#[tokio::test]
async fn token_info_unreadable_everywhere_stays_partial_and_says_why() {
    let (core, sleeves) = read_on(
        Some(&market()),
        Decimals::Reverts,
        TokenInfoAt::Never,
        Some(TokenInfoAt::Never),
    )
    .await;
    assert!(core.issues.contains(&"core_token_info_unavailable"));
    assert!(sleeves.partial);
    assert!(
        sleeves.notes.iter().any(|n| n == UNREACHED_NOTE),
        "{:?}",
        sleeves.notes
    );
    assert!(
        !sleeves.notes.iter().any(|n| n == USDC_NOTE),
        "{:?}",
        sleeves.notes
    );
    assert!(sleeves.unconfirmed_tokens[0].has_balance);
}
