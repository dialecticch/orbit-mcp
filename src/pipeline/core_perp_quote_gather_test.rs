//! Through `gather_at`: the perp conversion price comes from the installed packages' signed quote
//! reference, read at the order's pinned block, and each way it can fail is refused in plain words.
//! Exits are never blocked. Controlled transport only (no network).
use super::*;
use alloy::primitives::B256;
use alloy::sol_types::{SolCall, SolValue};
use axum::{Json, Router, routing::post};
use std::sync::{Arc, Mutex as StdMutex};

const REFERENCE: Address = Address::repeat_byte(0x77);
const MODULE: Address = Address::repeat_byte(2);

/// What the controlled chain answers, and what it was asked.
#[derive(Default)]
struct Chain {
    /// `decimals()` of the reference (and of the accounting currency).
    decimals: u8,
    /// `None` = the oracle price read reverts.
    price: Option<U256>,
    route_registered: bool,
    /// Core token 0's `weiDecimals + evmExtraWeiDecimals` (8 and -2 = 6).
    core_wei: (u8, i8),
    /// The mark and oracle price; 1_000_000 when unset.
    mark: Option<u64>,
    /// The position read: (szi, isolatedRawUsd, isIsolated); a cross long of 100 when unset.
    core_position: Option<(i64, i64, bool)>,
    /// The position read answers with an error that is no node's trouble.
    position_fail: bool,
    /// The account summary (accountValue, marginUsed, ntlPos, rawUsd).
    margin: Option<(i64, u64, u64, i64)>,
    /// Addresses with no contract code at the pinned block.
    no_code: Vec<Address>,
    /// The account's resting orders; `[]` when unset.
    orders: Option<Value>,
    /// The module's accounting currency (zero = the oracle's US dollars).
    accounting: Address,
    /// The market the order trades; "BTC" when unset.
    market: &'static str,
    /// Every oracle price read: (selector name, priced token, block tag).
    priced: Vec<(&'static str, Address, String)>,
    /// The block header served, when not block 100 with hash 0x01..: (number, hash byte).
    header: Option<(u64, u8)>,
    /// How many block reads still get the true header before `header`
    /// applies (a connection that answers the pin's check, then lies).
    header_skip: usize,
    /// The heads `eth_blockNumber` answers, in turn (the last one repeats); empty is 100.
    heads: Vec<u64>,
    /// Answers at blocks after 100 (a reference whose head moved on). Reads there are allowed only
    /// when this is set.
    later: Option<Later>,
    /// `decimals()` answers an empty `0x`.
    empty_decimals: bool,
    /// `decimals()` answers a transport-level error.
    decimals_fail: bool,
    /// Every `balanceOf` (raw units).
    held: U256,
}

/// What a reference answers at a block after 100.
#[derive(Clone, Default)]
struct Later {
    root: Option<B256>,
    decimals: Option<u8>,
    core_wei: Option<(u8, i8)>,
    route: Option<bool>,
    /// Every call there fails (a rate limit, a timeout).
    fail: bool,
}

struct Harness {
    ctx: PipelineCtx,
    cfg: MachineConfig,
    chain: Arc<StdMutex<Chain>>,
    endpoint: String,
    server: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
}

/// `now` is the harness's one block time: a block read twice across a second boundary must not
/// look like a different block ("source block changed").
fn block_json(header: Option<(u64, u8)>, asked: u64, now: u64) -> Value {
    let (number, hash) = header.unwrap_or((asked, 1));
    json!({"number":format!("{number:#x}"),"hash":format!("{:#x}",B256::repeat_byte(hash)),"parentHash":format!("{:#x}",B256::repeat_byte(2)),"sha3Uncles":format!("{:#x}",B256::ZERO),"miner":format!("{:#x}",Address::ZERO),"stateRoot":format!("{:#x}",B256::ZERO),"transactionsRoot":format!("{:#x}",B256::ZERO),"receiptsRoot":format!("{:#x}",B256::ZERO),"logsBloom":format!("0x{}","00".repeat(256)),"difficulty":"0x0","gasLimit":"0x1c9c380","gasUsed":"0x0","timestamp":format!("{now:#x}"),"extraData":"0x","mixHash":format!("{:#x}",B256::ZERO),"nonce":"0x0000000000000000","transactions":[],"uncles":[]})
}

async fn harness() -> Harness {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hyperliquid-native-orders.root.toml");
    let lib = crate::instructions::InstructionLibrary::load(
        &crate::settings::RootfileSource::Local(file),
    )
    .await
    .unwrap();
    let root = lib.root();
    let chain = Arc::new(StdMutex::new(Chain {
        decimals: 6,
        core_wei: (8, -2),
        ..Default::default()
    }));
    let block_time = chrono::Utc::now().timestamp() as u64;
    let rpc = {
        let chain = chain.clone();
        move |Json(req): Json<Value>| {
            let chain = chain.clone();
            async move {
                let result = match req["method"].as_str().unwrap() {
                    "eth_chainId" => json!("0x3e7"),
                    "eth_blockNumber" => {
                        let mut c = chain.lock().unwrap();
                        let head = if c.heads.len() > 1 {
                            c.heads.remove(0)
                        } else {
                            c.heads.first().copied().unwrap_or(100)
                        };
                        json!(format!("{head:#x}"))
                    }
                    "eth_getBlockByNumber" => {
                        let mut c = chain.lock().unwrap();
                        let header = if c.header_skip > 0 {
                            c.header_skip -= 1;
                            None
                        } else {
                            c.header
                        };
                        let head = c.heads.first().copied().unwrap_or(100);
                        let asked = req["params"][0]
                            .as_str()
                            .and_then(|t| u64::from_str_radix(t.strip_prefix("0x")?, 16).ok())
                            .unwrap_or(head);
                        block_json(header, asked, block_time)
                    }
                    "eth_getCode" => {
                        let at: Address = req["params"][0].as_str().unwrap().parse().unwrap();
                        assert_eq!(req["params"][1], "0x64", "code read at the pinned block");
                        if chain.lock().unwrap().no_code.contains(&at) {
                            json!("0x")
                        } else {
                            json!("0x6080")
                        }
                    }
                    "eth_call" => {
                        let call = &req["params"][0];
                        let to: Address = call["to"].as_str().unwrap().parse().unwrap();
                        let data = call.get("input").or_else(|| call.get("data")).unwrap();
                        let data: Bytes = serde_json::from_value(data.clone()).unwrap();
                        let tag = req["params"][1].as_str().unwrap_or("").to_string();
                        let mut c = chain.lock().unwrap();
                        let hex = format!("{to:#x}");
                        // A read after block 100 (a head re-read).
                        let after = tag
                            .strip_prefix("0x")
                            .and_then(|t| u64::from_str_radix(t, 16).ok())
                            .is_some_and(|n| n > 100);
                        let later = if after {
                            Some(c.later.clone().unwrap_or_else(|| {
                                panic!("read at {tag}, after the pinned block 0x64")
                            }))
                        } else {
                            None
                        };
                        if later.as_ref().is_some_and(|l| l.fail) {
                            return Json(
                                json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32005,"message":"limit exceeded"}}),
                            );
                        }
                        let later = later.unwrap_or_default();
                        let value = if hex.ends_with("080a") {
                            PerpAssetInfo {
                                coin: if c.market.is_empty() { "BTC" } else { c.market }.into(),
                                marginTableId: 1,
                                szDecimals: 5,
                                maxLeverage: 40,
                                onlyIsolated: false,
                            }
                            .abi_encode()
                        } else if hex.ends_with("080b") {
                            super::SpotInfo {
                                name: c.market.into(),
                                tokens: [150, 0],
                            }
                            .abi_encode()
                        } else if hex.ends_with("0806") || hex.ends_with("0807") {
                            c.mark.unwrap_or(1_000_000).abi_encode()
                        } else if hex.ends_with("0813") && c.position_fail {
                            return Json(
                                json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32000,"message":"header not found"}}),
                            );
                        } else if hex.ends_with("0813") {
                            let (szi, raw, isolated) = c.core_position.unwrap_or((100, 0, false));
                            Position {
                                szi,
                                entryNtl: 100_000_000,
                                isolatedRawUsd: raw,
                                leverage: 5,
                                isIsolated: isolated,
                            }
                            .abi_encode()
                        } else if hex.ends_with("080c") {
                            assert!(
                                tag == "0x64" || after,
                                "token info read at the pinned block"
                            );
                            assert_eq!(u32::abi_decode(&data).unwrap(), 0, "the margin token");
                            let (wei, extra) = later.core_wei.unwrap_or(c.core_wei);
                            CoreTokenInfo {
                                name: "USDC".into(),
                                spots: vec![],
                                deployerTradingFeeShare: 0,
                                deployer: Address::ZERO,
                                evmContract: Address::repeat_byte(0x6b),
                                szDecimals: 2,
                                weiDecimals: wei,
                                evmExtraWeiDecimals: extra,
                            }
                            .abi_encode()
                        } else if hex.ends_with("080f") {
                            c.margin
                                .unwrap_or((1_000_000_000, 20_000_000, 100_000_000, 0))
                                .abi_encode()
                        } else if to == MODULE {
                            let selector: [u8; 4] = data[..4].try_into().unwrap();
                            if selector == IOracleRegistry::getReferencePriceCall::SELECTOR {
                                let token = Address::abi_decode(&data[4..]).unwrap();
                                c.priced.push(("getReferencePrice", token, tag));
                                match c.price {
                                    Some(p) => p.abi_encode(),
                                    None => {
                                        return Json(
                                            json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":3,"message":"execution reverted"}}),
                                        );
                                    }
                                }
                            } else if selector == IOracleRegistry::getPriceCall::SELECTOR {
                                let (token, _) =
                                    <(Address, Address)>::abi_decode(&data[4..]).unwrap();
                                c.priced.push(("getPrice", token, tag));
                                match c.price {
                                    Some(p) => p.abi_encode(),
                                    None => {
                                        return Json(
                                            json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":3,"message":"execution reverted"}}),
                                        );
                                    }
                                }
                            } else if selector
                                == IOracleRegistry::isFeedRouteRegisteredCall::SELECTOR
                            {
                                later.route.unwrap_or(c.route_registered).abi_encode()
                            } else if selector == IMakinaXModule::accountingCurrencyCall::SELECTOR {
                                c.accounting.abi_encode()
                            } else {
                                later.root.unwrap_or(root).abi_encode()
                            }
                        } else if data[..4] == IErc20Symbol::symbolCall::SELECTOR {
                            assert_eq!(tag, "0x64", "symbol read at the pinned block");
                            ("WETH".to_string(),).abi_encode_params()
                        } else if data[..4] == IERC20::decimalsCall::SELECTOR {
                            if c.decimals_fail {
                                return Json(
                                    json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32000,"message":"header not found"}}),
                                );
                            } else if c.empty_decimals {
                                Vec::new()
                            } else {
                                U256::from(later.decimals.unwrap_or(c.decimals)).abi_encode()
                            }
                        } else if data[..4] == IERC20::balanceOfCall::SELECTOR {
                            // The policy NAV reads the Safe's idle balances at the facts block.
                            c.held.abi_encode()
                        } else {
                            panic!("unexpected eth_call to {hex}")
                        };
                        json!(Bytes::from(value))
                    }
                    other => panic!("unexpected read {other}"),
                };
                Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
            }
        }
    };
    let info = {
        let chain = chain.clone();
        move |Json(req): Json<Value>| {
            let market = match chain.lock().unwrap().market {
                "" => "BTC",
                m => m,
            };
            let orders = chain.lock().unwrap().orders.clone().unwrap_or(json!([]));
            async move {
                match req["type"].as_str().unwrap() {
                    "openOrders" | "frontendOpenOrders" => Json(orders),
                    "clearinghouseState" => Json(
                        json!({"assetPositions":[{"position":{"coin":market,"leverage":{"type":"cross","value":5}}}]}),
                    ),
                    "perpDexs" => Json(json!([null])),
                    other => panic!("unexpected info {other}"),
                }
            }
        }
    };
    let app = Router::new()
        .route("/rpc", post(rpc))
        .route("/info", post(info));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    // The port may have served an earlier stand-in; its pace must not carry over.
    crate::chain::pacing::forget(&format!("{base}/rpc"));
    crate::chain::pacing::forget(&format!("{base}/info"));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let mut settings = crate::setup::requirements::tests_support::demo_settings(false);
    settings.state_dir = Some(dir.path().into());
    let cfg = settings.machines.get_mut("demo").unwrap();
    cfg.chain = "hyperevm".into();
    cfg.safe = Address::repeat_byte(1);
    cfg.module = MODULE;
    let cfg = cfg.clone();
    settings.rpc_urls.clear();
    settings.rpc_urls.insert(
        "hyperevm".into(),
        crate::settings::Endpoints::from(format!("{base}/rpc").as_str()),
    );
    let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx_with_global(
        &settings,
        dir.path().join("mandates").join("global.toml"),
    )
    .await;
    let mut libraries = BTreeMap::new();
    libraries.insert("demo".into(), lib);
    ctx.libraries = Arc::new(libraries);
    Harness {
        ctx,
        cfg,
        chain,
        endpoint: format!("{base}/info"),
        server,
        _dir: dir,
    }
}

fn install(h: &Harness, id: &str, reference: Option<(Address, u8)>) {
    let mut manifest: crate::packages::PackageManifest = serde_json::from_str(include_str!(
        "../../tests/fixtures/hyperliquid-markets/prototype.json"
    ))
    .unwrap();
    manifest.package_id = id.into();
    manifest.chains.get_mut("999").unwrap().core_quote = reference.map(
        |(price_reference, evm_decimals)| crate::packages::CoreQuoteRef {
            core_token: 0,
            price_reference,
            evm_decimals,
        },
    );
    crate::packages::registry::PackageRegistry::new(h.ctx.settings.registry_dir())
        .install(
            "demo",
            crate::packages::registry::InstalledPackage {
                package_id: id.into(),
                version: "0.1.5".into(),
                installed_at_unix: 0,
                api_key: None,
                manifest,
                content_hash: None,
                signed_manifest: None,
            },
        )
        .unwrap();
}

/// `name` is the rooted action; `reduce_only`/`tif` shape the captured order.
async fn gather(
    h: &Harness,
    name: &str,
    reduce_only: bool,
    currency: Address,
) -> Result<Option<Risk>> {
    let (call, built, sim) = inputs(h, name, reduce_only);
    gather_at(
        &h.ctx,
        "demo",
        &h.cfg,
        &call,
        &built,
        &sim,
        currency,
        &h.endpoint,
    )
    .await
}

/// The call, the built transaction and the captured simulation for one order.
fn inputs(h: &Harness, name: &str, reduce_only: bool) -> (CallSpec, BuiltCall, SimulationResult) {
    let lib = h.ctx.lib("demo").unwrap();
    let action = lib
        .iter()
        .find(|a| a.action == name && a.instruction.position_id == U256::from(1101))
        .unwrap()
        .qualified_name
        .clone();
    let params = serde_json::from_value(if name == "close_position" {
        json!({"is_buy":false,"limit_px":"100000000000","sz":"100","slot":"0"})
    } else {
        json!({"is_buy":true,"limit_px":"100000000000","sz":"100","reduce_only":reduce_only,"tif":"2","slot":"0"})
    })
    .unwrap();
    let call = CallSpec::Harvest {
        action,
        params,
        swap_orders: vec![],
    };
    let built = crate::writes::build_call(&h.cfg, lib, &call).unwrap();
    let close = name == "close_position";
    let intent = CoreLimitOrder {
        asset: 0,
        isBuy: !close,
        limitPx: 10_000_000_000_000,
        sz: 100_000,
        reduceOnly: reduce_only || close,
        tif: if close { 3 } else { 2 },
        cloid: 1,
    };
    let mut bytes = vec![1, 0, 0, 1];
    bytes.extend(intent.abi_encode());
    let sim = SimulationResult {
        core_writer: Some(crate::writes::corewriter::CoreWriterEvidence {
            dropped_ours: false,
            account: h.cfg.safe,
            actions: vec![Bytes::from(bytes)],
            complete: true,
        }),
        sim_receipt: crate::writes::receipts::SimReceipt {
            id: "controlled".into(),
            issued_block: 100,
            expires_block: 120,
        },
        success: true,
        operating_mode: "OPEN".into(),
        block: 100,
        backend: "fork".into(),
        gas_estimate: None,
        gas_budget: None,
        expected: None,
        balance_diffs: vec![],
        error: None,
        backend_override_ignored: None,
        fork_state: Some("clean".into()),
        fork_state_note: None,
        sim_backend_fallback_from: None,
        fidelity_note: None,
        call: crate::writes::simulate::CallEcho {
            from: format!("{:#x}", h.cfg.safe),
            to: format!("{:#x}", built.to),
            data: format!("{}", built.data),
            value: built.value.to_string(),
        },
        policy: None,
        timings: None,
        ready_to_execute: None,
        next: None,
    };
    (call, built, sim)
}

fn refused(r: Result<Option<Risk>>) -> (String, String) {
    match r {
        Err(Error::PolicyDenied {
            rule, explanation, ..
        }) => (rule, explanation),
        Err(other) => panic!("expected a plain refusal, got {other}"),
        Ok(_) => panic!("expected a refusal, the order was allowed"),
    }
}

fn usd(dollars: u64) -> U256 {
    U256::from(dollars) * U256::from(10u64).pow(U256::from(18))
}

/// With nothing declared, a USDC-accounted Safe keeps working 1:1; a US-dollar mandate is refused
/// in plain words and the built-in address is never priced. Exits are never blocked.
#[tokio::test]
async fn nothing_declared_keeps_usdc_working_and_refuses_usd_plainly() {
    let h = harness().await;
    let risk = gather(&h, "place_limit_order", false, USDC)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        risk.notional,
        Some(U256::from(100_000_000u64)),
        "1:1, as in 0.1.1"
    );

    // A US-dollar mandate with no price route for USDC on the module: the
    // module's own oracle has nothing to say, so it is refused in plain words.
    let (rule, why) = refused(gather(&h, "place_limit_order", false, Address::ZERO).await);
    assert_eq!(rule, "core_quote.quote_undeclared");
    assert_eq!(why, Gap::QuoteUndeclared.sentence());
    for (_, token, tag) in h.chain.lock().unwrap().priced.iter() {
        assert_eq!((*token, tag.as_str()), (USDC, "0x64"));
    }

    // Under exactly these conditions, a reduce-only order and a close are still allowed.
    let reduce = gather(&h, "place_limit_order", true, Address::ZERO)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        reduce.direction,
        Some(crate::policy::engine::Direction::Decrease)
    );
    assert!(reduce.notional.is_none() && reduce.exposure.is_none() && reduce.leverage.is_none());
    let close = gather(&h, "close_position", false, Address::ZERO)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        close.direction,
        Some(crate::policy::engine::Direction::Decrease)
    );
    h.server.abort();
}

/// A declared reference prices a US-dollar mandate (not the built-in address), at the order's
/// pinned block.
#[tokio::test]
async fn a_declared_reference_prices_usd_at_the_pinned_block() {
    let h = harness().await;
    install(&h, "hyperliquid-perps", Some((REFERENCE, 6)));
    h.chain.lock().unwrap().price = Some(usd(1));
    let risk = gather(&h, "place_limit_order", false, Address::ZERO)
        .await
        .unwrap()
        .unwrap();
    // $100 of order at $1 per USDC, in 18-decimal dollars.
    assert_eq!(risk.notional, Some(usd(100)));
    let priced = h.chain.lock().unwrap().priced.clone();
    assert!(!priced.is_empty());
    for (kind, token, tag) in &priced {
        assert_eq!((*kind, *token), ("getReferencePrice", REFERENCE));
        assert_eq!(tag, "0x64", "read at the order's pinned block");
    }
    // The account counted against the value limits uses the same price.
    let exposure = risk.exposure.unwrap().unwrap();
    assert_eq!(exposure.account_value, usd(1_000));
    h.server.abort();
}

/// The declared reference wins over the built-in identity; and when the accounting currency IS the
/// declared reference, it is 1:1 at its own decimals, confirmed on chain.
#[tokio::test]
async fn the_declared_reference_wins_and_is_an_identity_only_for_itself() {
    let h = harness().await;
    install(&h, "hyperliquid-perps", Some((REFERENCE, 6)));
    h.chain.lock().unwrap().price = Some(U256::from(999_000u64));
    let risk = gather(&h, "place_limit_order", false, USDC)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(risk.notional, Some(U256::from(99_900_000u64)));
    assert_eq!(h.chain.lock().unwrap().priced[0].0, "getPrice");

    h.chain.lock().unwrap().priced.clear();
    let risk = gather(&h, "place_limit_order", false, REFERENCE)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(risk.notional, Some(U256::from(100_000_000u64)));
    assert!(
        h.chain.lock().unwrap().priced.is_empty(),
        "identity needs no price"
    );
    // The chain disagrees with the declared scale: refused, never mis-scaled.
    h.chain.lock().unwrap().decimals = 8;
    let (rule, _) = refused(gather(&h, "place_limit_order", false, REFERENCE).await);
    assert_eq!(rule, "core_quote.quote_invalid");
    h.server.abort();
}

/// Decimals the chain contradicts, a missing feed route (the refusal names the settings change) and
/// a failed price read are each refused in their own words; exits still pass.
#[tokio::test]
async fn each_unpriceable_cause_is_refused_in_its_own_words() {
    let h = harness().await;
    install(&h, "hyperliquid-perps", Some((REFERENCE, 6)));

    h.chain.lock().unwrap().decimals = 8;
    let (rule, _) = refused(gather(&h, "place_limit_order", false, Address::ZERO).await);
    assert_eq!(rule, "core_quote.quote_invalid");
    assert!(
        h.chain.lock().unwrap().priced.is_empty(),
        "not priced at the wrong scale"
    );
    h.chain.lock().unwrap().decimals = 6;

    // The price read reverts and the reference has no feed route yet.
    let (rule, why) = refused(gather(&h, "place_limit_order", false, Address::ZERO).await);
    assert_eq!(rule, "core_quote.quote_route_missing");
    assert!(why.contains("pending settings change"), "{why}");

    // The route exists but the read still fails: a retry can help.
    h.chain.lock().unwrap().route_registered = true;
    let (rule, _) = refused(gather(&h, "place_limit_order", false, Address::ZERO).await);
    assert_eq!(rule, "core_quote.quote_unpriced");

    // A zero price is not a price.
    h.chain.lock().unwrap().price = Some(U256::ZERO);
    let (rule, _) = refused(gather(&h, "place_limit_order", false, Address::ZERO).await);
    assert_eq!(rule, "core_quote.quote_unpriced");

    assert!(
        gather(&h, "place_limit_order", true, Address::ZERO)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        gather(&h, "close_position", false, Address::ZERO)
            .await
            .unwrap()
            .is_some()
    );
    h.server.abort();
}

/// A conflict refuses with no price read, and an unreadable package store refuses, even for a
/// USDC-accounted Safe, rather than falling back to the built-in identity.
#[tokio::test]
async fn a_conflict_or_an_unreadable_store_refuses_without_a_price_read() {
    let h = harness().await;
    install(&h, "hyperliquid-perps", Some((REFERENCE, 6)));
    install(
        &h,
        "hyperliquid-spot",
        Some((Address::repeat_byte(0x78), 6)),
    );
    h.chain.lock().unwrap().price = Some(usd(1));
    let (rule, _) = refused(gather(&h, "place_limit_order", false, Address::ZERO).await);
    assert_eq!(rule, "core_quote.quote_conflict");
    assert!(h.chain.lock().unwrap().priced.is_empty());

    let dir = h.ctx.settings.registry_dir();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "json") {
            std::fs::write(&path, "{ not json").unwrap();
        }
    }
    let (rule, _) = refused(gather(&h, "place_limit_order", false, USDC).await);
    assert_eq!(
        rule, "core_quote.quote_unpriced",
        "never 1:1 on an unreadable store"
    );
    assert!(
        gather(&h, "place_limit_order", true, USDC)
            .await
            .unwrap()
            .is_some()
    );
    h.server.abort();
}

/// Every source of the quote, the built-in identity match included, passes the SAME checks at the
/// pinned block: the Core margin token's decimals, contract code at the address, and the address's
/// own decimals. Any mismatch refuses; the identity sources are never priced.
#[tokio::test]
async fn every_quote_source_passes_the_same_checks_and_fails_closed() {
    let h = harness().await;
    let invalid = |r| refused(r).0 == "core_quote.quote_invalid";

    // The built-in identity: the address's own decimals.
    h.chain.lock().unwrap().decimals = 8;
    assert!(invalid(gather(&h, "place_limit_order", false, USDC).await));
    h.chain.lock().unwrap().decimals = 6;
    // ... the Core margin token's decimals.
    h.chain.lock().unwrap().core_wei = (8, 0);
    assert!(invalid(gather(&h, "place_limit_order", false, USDC).await));
    h.chain.lock().unwrap().core_wei = (8, -2);
    // ... code at the address.
    h.chain.lock().unwrap().no_code = vec![USDC];
    assert!(invalid(gather(&h, "place_limit_order", false, USDC).await));
    h.chain.lock().unwrap().no_code.clear();
    assert!(
        gather(&h, "place_limit_order", false, USDC)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        h.chain.lock().unwrap().priced.is_empty(),
        "the fallback is never priced"
    );

    // The declared reference, priced and as the accounting currency itself.
    install(&h, "hyperliquid-perps", Some((REFERENCE, 6)));
    h.chain.lock().unwrap().price = Some(usd(1));
    for currency in [Address::ZERO, REFERENCE] {
        h.chain.lock().unwrap().core_wei = (8, 0);
        assert!(invalid(
            gather(&h, "place_limit_order", false, currency).await
        ));
        h.chain.lock().unwrap().core_wei = (8, -2);
        h.chain.lock().unwrap().no_code = vec![REFERENCE];
        assert!(invalid(
            gather(&h, "place_limit_order", false, currency).await
        ));
        h.chain.lock().unwrap().no_code.clear();
        assert!(
            gather(&h, "place_limit_order", false, currency)
                .await
                .unwrap()
                .is_some()
        );
    }
    // Exits never wait on any of it.
    h.chain.lock().unwrap().core_wei = (8, 0);
    assert!(
        gather(&h, "place_limit_order", true, USDC)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        gather(&h, "close_position", false, USDC)
            .await
            .unwrap()
            .is_some()
    );
    h.server.abort();
}

/// Limits in US dollars (the module's oracle reference), no package declaration, and a USDC price
/// route set by hand on the module: a HYPE increase is allowed, priced by the module's OWN oracle
/// at the order's block. A package-declared reference still wins.
#[tokio::test]
async fn the_owners_usd_mandate_with_a_hand_set_usdc_route_keeps_trading() {
    let h = harness().await;
    {
        let mut c = h.chain.lock().unwrap();
        c.market = "HYPE";
        c.route_registered = true;
        c.price = Some(usd(1));
    }
    let risk = gather(&h, "place_limit_order", false, Address::ZERO)
        .await
        .expect("a HYPE increase is allowed, as in rc.3")
        .unwrap();
    assert_eq!(
        risk.direction,
        Some(crate::policy::engine::Direction::Increase)
    );
    assert_eq!(risk.notional, Some(usd(100)));
    assert!(
        matches!(risk.leverage, Some(Ok(_))),
        "{:?}",
        risk.leverage.as_ref().map(|r| r.as_ref().err())
    );
    let priced = h.chain.lock().unwrap().priced.clone();
    assert!(!priced.is_empty());
    for (kind, token, tag) in &priced {
        assert_eq!(
            (*kind, *token, tag.as_str()),
            ("getReferencePrice", USDC, "0x64")
        );
    }
    // The read fails: refused, a retry can help.
    h.chain.lock().unwrap().price = None;
    let (rule, _) = refused(gather(&h, "place_limit_order", false, Address::ZERO).await);
    assert_eq!(rule, "core_quote.quote_unpriced");
    // The built-in identity passes the same on-chain checks before its price is used.
    h.chain.lock().unwrap().price = Some(usd(1));
    h.chain.lock().unwrap().decimals = 8;
    let (rule, _) = refused(gather(&h, "place_limit_order", false, Address::ZERO).await);
    assert_eq!(rule, "core_quote.quote_invalid");
    h.chain.lock().unwrap().decimals = 6;
    // A declared reference wins over the hand-set route.
    install(&h, "hyperliquid-perps", Some((REFERENCE, 6)));
    h.chain.lock().unwrap().priced.clear();
    gather(&h, "place_limit_order", false, Address::ZERO)
        .await
        .unwrap();
    assert!(
        h.chain
            .lock()
            .unwrap()
            .priced
            .iter()
            .all(|(_, t, _)| *t == REFERENCE)
    );
    h.server.abort();
}

/// A WETH-accounted Safe with nothing declared and no USDC route is told its limits count in WETH,
/// read from the token's own symbol, never "US dollars".
#[tokio::test]
async fn a_non_usd_safe_is_refused_in_its_own_currency() {
    let h = harness().await;
    let weth = Address::repeat_byte(0x55);
    let (rule, why) = refused(gather(&h, "place_limit_order", false, weth).await);
    assert_eq!(rule, "core_quote.quote_undeclared");
    assert!(why.starts_with("Your limits count value in WETH,"), "{why}");
    assert!(!why.contains("US dollars"), "{why}");
    h.server.abort();
}

/// The live shape end to end, through the FULL policy verdict (`policy_for`, the path simulate and
/// execute both take): a signed G1 mandate over one HyperEVM Safe, limits in US dollars (accounting
/// currency = the oracle reference), nothing declared, a USDC price route set by hand on the
/// module, and a HYPE increase. The verdict allows it, priced by the module's own oracle at the
/// pinned block; without the route the same order is refused in plain words.
#[tokio::test]
async fn the_owners_shape_passes_the_full_policy_verdict() {
    let _info = INFO_LOCK.lock().await;
    let h = harness().await;
    {
        let mut c = h.chain.lock().unwrap();
        c.market = "HYPE";
        c.route_registered = true;
        c.price = Some(usd(1));
    }
    *TEST_INFO.lock().unwrap() = Some(h.endpoint.clone());
    h.ctx
        .indexer
        .lock()
        .unwrap()
        .insert_snapshot(&crate::indexer::SnapshotRow {
            machine: "demo".into(),
            block: 90,
            ts_unix: chrono::Utc::now().timestamp(),
            nav: "5000.00".into(),
            nav_currency: "USD".into(),
            positions_json: "[]".into(),
            balances_json: "[]".into(),
            guardrails_json: "{}".into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(18),
        })
        .unwrap();
    let g1 = crate::policy::global::parse_global(
        "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"demo\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"100000\"\ndaily_deployment = \"1000000\"\n\
         max_protocol_concentration_pct = 50\nmax_position_concentration_pct = 50\n\
         max_perp_leverage = \"5.00\"\n\
         [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"90000\"\nabove_daily = \"900000\"\n",
    )
    .unwrap();
    h.ctx
        .mandates
        .activate_global(&g1)
        .expect("the G1 activates");
    let (call, built, sim) = inputs(&h, "place_limit_order", false);
    let result = super::super::policy_for(&h.ctx, "demo", &h.cfg, &call, &built, &sim, true).await;
    *TEST_INFO.lock().unwrap() = None;
    let result = result.expect("the full verdict evaluates");
    assert!(
        matches!(result.verdict, crate::policy::engine::Verdict::Allow),
        "the owner's HYPE increase is allowed: {:?}",
        result.verdict
    );
    let priced = h.chain.lock().unwrap().priced.clone();
    assert!(
        priced
            .iter()
            .all(|(k, t, b)| *k == "getReferencePrice" && *t == USDC && b == "0x64")
    );
    assert!(!priced.is_empty());

    // The same order without the hand-set route: refused in plain words,
    // never priced at an invented 1:1.
    h.chain.lock().unwrap().route_registered = false;
    h.chain.lock().unwrap().price = None;
    *TEST_INFO.lock().unwrap() = Some(h.endpoint.clone());
    let refused = super::super::policy_for(&h.ctx, "demo", &h.cfg, &call, &built, &sim, true).await;
    *TEST_INFO.lock().unwrap() = None;
    match refused {
        Err(Error::PolicyDenied {
            rule, explanation, ..
        }) => {
            assert_eq!(rule, "core_quote.quote_undeclared");
            assert!(explanation.starts_with("Your limits count value in US dollars"));
        }
        Err(e) => panic!("expected the plain refusal, got {e}"),
        Ok(r) => panic!("expected a refusal, got {:?}", r.verdict),
    }
    h.server.abort();
}

/// Reduces are never blocked. A reduce-only order carries no exposure figure, so nothing about the
/// account's other resting orders, a grouped order that is not reduce-only, or one whose grouped
/// orders cannot be read, can refuse it. The same orders still refuse an increase.
#[tokio::test]
async fn a_reduce_only_order_is_never_refused_by_the_resting_order_rules() {
    let h = harness().await;
    let row = |children: Option<Value>| {
        let mut r = json!({"coin":"BTC","side":"B","limitPx":"90000","sz":"0.01",
            "isTrigger":false,"triggerPx":"0.0","isPositionTpsl":false,"reduceOnly":false});
        if let Some(c) = children {
            r["children"] = c;
        }
        json!([r])
    };
    for orders in [
        row(Some(json!([{"coin":"BTC","reduceOnly":false}]))),
        row(None),
    ] {
        h.chain.lock().unwrap().orders = Some(orders.clone());
        let reduce = gather(&h, "place_limit_order", true, USDC)
            .await
            .unwrap_or_else(|e| panic!("a reduce-only order was refused: {e} ({orders})"))
            .unwrap();
        assert_eq!(
            reduce.direction,
            Some(crate::policy::engine::Direction::Decrease)
        );
        assert_eq!(reduce.gross_after, None);
        assert!(reduce.leverage.is_none() && reduce.exposure.is_none());
        assert!(gather(&h, "close_position", false, USDC).await.is_ok());
        assert!(
            gather(&h, "place_limit_order", false, USDC).await.is_err(),
            "the same orders still refuse an increase"
        );
    }
    h.server.abort();
}

/// A LIVE Core order (not a practice one) has its precompile reads confirmed on a reference at the
/// same block when one answers. With no reference at all it is pinned at the configured connection's
/// own newest block (number and hash) and read there, unconfirmed.
#[tokio::test]
async fn a_live_core_order_without_a_reference_goes_ahead_unconfirmed() {
    let h = harness().await;
    crate::onboard::reference_rpc::set_test_references(vec!["http://127.0.0.1:1".into()]);
    let (call, built, sim) = inputs(&h, "place_limit_order", false);
    let live = super::gather_at(
        &h.ctx,
        "demo",
        &h.cfg,
        &call,
        &built,
        &sim,
        USDC,
        &h.endpoint,
    );
    // The order is marked unconfirmed.
    let (risk, unconfirmed) = crate::reads::pinned_call::confirming_noted(live).await;
    assert!(risk.unwrap().unwrap().notional.is_some());
    assert!(
        unconfirmed.unconfirmed,
        "reads no reference confirmed are marked"
    );
    // The same order as practice reads its own fork.
    assert!(gather(&h, "place_limit_order", false, USDC).await.is_ok());
}

/// For a LIVE Core order the conversion price, the quote's code and decimals and the feed-route
/// answer are confirmed on the reference at the pinned block. A configured connection that fakes
/// the oracle price is refused; an honest one passes.
#[tokio::test]
async fn a_live_core_order_with_a_faked_oracle_price_is_refused() {
    let h = harness().await;
    let reference = harness().await;
    install(&h, "hyperliquid-perps", Some((REFERENCE, 6)));
    install(&reference, "hyperliquid-perps", Some((REFERENCE, 6)));
    h.chain.lock().unwrap().price = Some(usd(1) / U256::from(10));
    reference.chain.lock().unwrap().price = Some(usd(1));
    let url = reference.ctx.settings.rpc_urls["hyperevm"]
        .primary()
        .unwrap()
        .to_string();
    crate::onboard::reference_rpc::set_test_references(vec![url]);
    let live = |h: &Harness| {
        let (call, built, sim) = inputs(h, "place_limit_order", false);
        let ctx = h.ctx.clone();
        let cfg = h.cfg.clone();
        let endpoint = h.endpoint.clone();
        async move {
            crate::reads::pinned_call::confirming(super::gather_at(
                &ctx,
                "demo",
                &cfg,
                &call,
                &built,
                &sim,
                Address::ZERO,
                &endpoint,
            ))
            .await
        }
    };
    let refused = live(&h).await;
    let Err(why) = refused else {
        panic!("a faked oracle price must be refused");
    };
    // The difference is reported to be recorded as a pause.
    let (_, noted) = {
        let (call, built, sim) = inputs(&h, "place_limit_order", false);
        crate::reads::pinned_call::confirming_noted(super::gather_at(
            &h.ctx,
            "demo",
            &h.cfg,
            &call,
            &built,
            &sim,
            Address::ZERO,
            &h.endpoint,
        ))
        .await
    };
    assert!(
        noted
            .contradiction
            .as_ref()
            .is_some_and(|(w, fact)| w.contains("conversion price differs")
                && *fact == super::price_fact(h.cfg.module, REFERENCE, Address::ZERO)),
        "{noted:?}"
    );
    // The quote refusal (the price could not be confirmed); the honest run below differs only in
    // the configured price.
    match why {
        Error::PolicyDenied { rule, .. } => assert_eq!(rule, "core_quote.quote_unpriced"),
        other => panic!("expected the quote refusal, got {other}"),
    }
    // The same order with the honest price passes, confirmed.
    h.chain.lock().unwrap().price = Some(usd(1));
    let risk = live(&h).await.unwrap().unwrap();
    assert_eq!(risk.notional, Some(usd(100)));
}

/// A LIVE Core order reads only the block a reference pinned. A configured connection that answers
/// that block with another block's header (another number, or another hash) is refused, and
/// nothing is read from it.
#[tokio::test]
async fn a_live_core_order_on_another_block_than_the_pinned_one_is_refused() {
    let reference = harness().await;
    let url = reference.ctx.settings.rpc_urls["hyperevm"]
        .primary()
        .unwrap()
        .to_string();
    // Lying from the start, and lying only after answering the pin's own
    // block check truthfully (then the header itself is what is checked).
    for (header, skip) in [
        ((99, 1), 0),
        ((100, 0x22), 0),
        ((99, 1), 1),
        ((100, 0x22), 1),
    ] {
        let h = harness().await;
        h.chain.lock().unwrap().header = Some(header);
        h.chain.lock().unwrap().header_skip = skip;
        crate::onboard::reference_rpc::set_test_references(vec![url.clone()]);
        let (call, built, sim) = inputs(&h, "place_limit_order", false);
        let live = super::gather_at(
            &h.ctx,
            "demo",
            &h.cfg,
            &call,
            &built,
            &sim,
            USDC,
            &h.endpoint,
        );
        match crate::reads::pinned_call::confirming(live).await {
            Err(Error::PolicyDenied { explanation, .. }) => {
                assert!(
                    explanation.contains("block") || explanation.contains("behind the network"),
                    "{header:?}: {explanation}"
                )
            }
            Err(other) => panic!("{header:?}: expected a facts refusal, got {other}"),
            Ok(_) => panic!("{header:?}: a different block must be refused"),
        }
    }
}

/// A LIVE Core order through `gather_at`, confirmed on `reference`.
async fn live_on(
    h: &Harness,
    reference: &Harness,
    name: &str,
    reduce_only: bool,
    currency: Address,
) -> Result<Option<Risk>> {
    let url = reference.ctx.settings.rpc_urls["hyperevm"]
        .primary()
        .unwrap()
        .to_string();
    crate::onboard::reference_rpc::set_test_references(vec![url]);
    let (call, built, sim) = inputs(h, name, reduce_only);
    crate::reads::pinned_call::confirming(super::gather_at(
        &h.ctx,
        "demo",
        &h.cfg,
        &call,
        &built,
        &sim,
        currency,
        &h.endpoint,
    ))
    .await
}

/// [`live_on`], and what the confirming task saw.
async fn live_noted(
    h: &Harness,
    reference: &Harness,
    name: &str,
    reduce_only: bool,
) -> (
    Result<Option<Risk>>,
    Option<(String, String)>,
    Option<crate::policy::engine::Direction>,
) {
    let url = reference.ctx.settings.rpc_urls["hyperevm"]
        .primary()
        .unwrap()
        .to_string();
    crate::onboard::reference_rpc::set_test_references(vec![url]);
    let (call, built, sim) = inputs(h, name, reduce_only);
    let (risk, noted) = crate::reads::pinned_call::confirming_noted(super::gather_at(
        &h.ctx,
        "demo",
        &h.cfg,
        &call,
        &built,
        &sim,
        USDC,
        &h.endpoint,
    ))
    .await;
    let direction = risk.as_ref().ok().and_then(|r| r.as_ref()?.direction);
    (risk, noted.contradiction, direction)
}

/// The mark and oracle price move between two honest answers. The order goes on, counted at the
/// higher price, and nothing is recorded: not for an increase, a reduce-only order or a close.
#[tokio::test]
async fn a_moved_mark_price_pauses_nothing_and_counts_at_the_higher_answer() {
    use crate::policy::engine::Direction;
    let (h, reference) = (harness().await, harness().await);
    for (ours, theirs) in [(1_000_000, 1_000_500), (1_000_500, 1_000_000)] {
        h.chain.lock().unwrap().mark = Some(ours);
        reference.chain.lock().unwrap().mark = Some(theirs);
        let (risk, contradiction, _) = live_noted(&h, &reference, "place_limit_order", false).await;
        assert_eq!(contradiction, None);
        assert_eq!(
            risk.unwrap().unwrap().notional,
            Some(U256::from(100_050_000u64)),
            "0.001 at 100,050"
        );
        for (name, reduce_only) in [("place_limit_order", true), ("close_position", false)] {
            let (risk, contradiction, direction) =
                live_noted(&h, &reference, name, reduce_only).await;
            assert!(risk.is_ok(), "{name}");
            assert_eq!(contradiction, None, "{name}");
            assert_eq!(direction, Some(Direction::Decrease), "{name}");
        }
    }
    // No price on one side refuses this order only.
    reference.chain.lock().unwrap().mark = Some(0);
    let (risk, contradiction, _) = live_noted(&h, &reference, "place_limit_order", false).await;
    assert!(risk.is_err());
    assert_eq!(contradiction, None);
}

/// With an open position the account summary moves with the price. Two answers record nothing, and
/// each limit counts the stricter figure, whichever connection gave it.
#[tokio::test]
async fn a_moved_account_summary_pauses_nothing_and_counts_the_stricter_figures() {
    let (h, reference) = (harness().await, harness().await);
    let set = |ours, theirs| {
        h.chain.lock().unwrap().margin = Some(ours);
        reference.chain.lock().unwrap().margin = Some(theirs);
    };
    let one = (1_000_000_000, 20_000_000, 100_000_000, 7);
    let other = (990_000_000, 21_000_000, 105_000_000, 9);
    let strict = (990_000_000, 21_000_000, 105_000_000, 7);
    let mut seen = Vec::new();
    for (ours, theirs) in [(strict, strict), (one, other), (other, one)] {
        set(ours, theirs);
        let (risk, contradiction, _) = live_noted(&h, &reference, "place_limit_order", false).await;
        assert_eq!(contradiction, None);
        let risk = risk.unwrap().unwrap();
        let e = risk.exposure.unwrap().unwrap();
        let l = risk.leverage.unwrap().unwrap();
        seen.push((
            e.account_value,
            e.position_margin_after,
            e.account_margin_after,
            l.gross_after,
            l.equity,
        ));
    }
    assert_eq!(seen[1], seen[0]);
    assert_eq!(seen[2], seen[0]);
    // An account below zero on either side is never counted as an account.
    let below = (-1, 20_000_000, 100_000_000, 0);
    for (ours, theirs) in [(one, below), (below, one)] {
        set(ours, theirs);
        let (risk, contradiction, _) = live_noted(&h, &reference, "place_limit_order", false).await;
        assert_eq!(contradiction, None);
        let gap = risk.unwrap().unwrap().exposure.unwrap().unwrap_err();
        assert_eq!(gap.gap, Gap::NegativeValue);
    }
}

/// A position that differs is still a difference: refused, and recorded.
#[tokio::test]
async fn a_different_position_is_still_a_contradiction() {
    let (h, reference) = (harness().await, harness().await);
    h.chain.lock().unwrap().core_position = Some((50, 0, false));
    let (risk, contradiction, _) = live_noted(&h, &reference, "place_limit_order", false).await;
    assert!(risk.is_err());
    let (_, fact) = contradiction.expect("recorded");
    assert!(fact.contains("0813"), "{fact}");
}

/// An isolated short has more margin posted at the lower price, and more notional at the higher
/// one: with two prices, each limit counts at least what either price alone gives.
#[tokio::test]
async fn an_isolated_short_counts_the_stricter_of_two_prices() {
    let (h, reference) = (harness().await, harness().await);
    // 0.001 short with 200 USD of raw collateral: posted 100 at 100,000 and 50 at 150,000.
    for c in [&h, &reference] {
        c.chain.lock().unwrap().core_position = Some((-100, 200_000_000, true));
    }
    let mut seen = Vec::new();
    for (ours, theirs) in [
        (1_000_000, 1_000_000),
        (1_500_000, 1_500_000),
        (1_000_000, 1_500_000),
        (1_500_000, 1_000_000),
    ] {
        h.chain.lock().unwrap().mark = Some(ours);
        reference.chain.lock().unwrap().mark = Some(theirs);
        let (risk, contradiction, _) = live_noted(&h, &reference, "place_limit_order", false).await;
        assert_eq!(contradiction, None);
        let e = risk.unwrap().unwrap().exposure.unwrap().unwrap();
        seen.push((e.position_margin_after, e.account_margin_after));
    }
    let strict = (seen[0].0.max(seen[1].0), seen[0].1.max(seen[1].1));
    assert!(
        seen[0].0 > seen[1].0,
        "the lower price is the strict one here"
    );
    assert_eq!(seen[2], strict);
    assert_eq!(seen[3], strict);
}

/// A reference pinned at 100 whose head then moves to 101, answering
/// `later` there.
async fn moving_reference(later: Later) -> Harness {
    let reference = harness().await;
    {
        let mut c = reference.chain.lock().unwrap();
        c.heads = vec![100, 100, 101];
        c.later = Some(later);
    }
    reference
}

/// A configured connection that serves the pinned block 100 and then moves to 101, answering
/// `later` there (the head re-read is on it).
async fn moving_connection(later: Later) -> Harness {
    let h = harness().await;
    {
        let mut c = h.chain.lock().unwrap();
        c.heads = vec![100, 101];
        c.later = Some(later);
    }
    h
}

/// With nothing changed at the head, a live increase and a reduce-only close both pass, read at the
/// pinned block 100 (the harness panics on a pinned read anywhere else).
#[tokio::test]
async fn a_live_core_order_passes_when_the_settings_still_stand_at_the_head() {
    let h = harness().await;
    let reference = moving_reference(Later::default()).await;
    let risk = live_on(&h, &reference, "place_limit_order", false, USDC)
        .await
        .unwrap()
        .unwrap();
    assert!(risk.notional.is_some());
    let reference = moving_reference(Later::default()).await;
    let close = live_on(&h, &reference, "close_position", false, USDC)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        close.direction,
        Some(crate::policy::engine::Direction::Decrease)
    );
}

/// The pin is the reference's head, never the configured connection's newest block. A configured
/// connection that says its head is 105 is still read at 100 (the harness panics on a read at 105).
#[tokio::test]
async fn a_live_core_order_is_read_at_the_reference_head_not_the_connections() {
    let h = harness().await;
    h.chain.lock().unwrap().heads = vec![105];
    // The settings are re-read at the connection's own head (105), unchanged there; every other
    // read is at the pinned 100.
    h.chain.lock().unwrap().later = Some(Later::default());
    let reference = harness().await;
    live_on(&h, &reference, "place_limit_order", false, USDC)
        .await
        .unwrap()
        .unwrap();
}

/// The permissions root changed at the configured connection's head: refused as a change.
#[tokio::test]
async fn a_live_core_order_whose_root_changed_at_the_head_is_refused() {
    let h = moving_connection(Later {
        root: Some(B256::repeat_byte(0x99)),
        ..Default::default()
    })
    .await;
    let reference = harness().await;
    match live_on(&h, &reference, "place_limit_order", false, USDC).await {
        Err(Error::PolicyDenied {
            rule, explanation, ..
        }) => {
            assert_eq!(rule, "facts.reference");
            assert!(
                explanation.contains("permissions root changed"),
                "{explanation}"
            );
        }
        other => panic!(
            "a changed root must be refused, got {}",
            other
                .map(|_| "a pass".to_string())
                .unwrap_or_else(|e| e.to_string())
        ),
    }
}

/// The configured connection fails every read at its head: refused as "could not confirm", never
/// as a change. A reference that fails at its head proves nothing and holds nothing back.
#[tokio::test]
async fn a_live_core_order_whose_head_reread_fails_is_could_not_confirm() {
    let h = harness().await;
    let reference = moving_reference(Later {
        fail: true,
        ..Default::default()
    })
    .await;
    live_on(&h, &reference, "place_limit_order", false, USDC)
        .await
        .unwrap()
        .unwrap();
    let h = moving_connection(Later {
        fail: true,
        ..Default::default()
    })
    .await;
    let reference = harness().await;
    match live_on(&h, &reference, "place_limit_order", false, USDC).await {
        Err(Error::PolicyDenied { explanation, .. }) => {
            assert!(explanation.contains("could not confirm"), "{explanation}");
            assert!(!explanation.contains("changed"), "{explanation}");
        }
        other => panic!(
            "a failed re-read must be refused, got {}",
            other
                .map(|_| "a pass".to_string())
                .unwrap_or_else(|e| e.to_string())
        ),
    }
}

/// The conversion token's decimals, or the margin token's, changed at the configured connection's
/// head: refused, as a mismatch.
#[tokio::test]
async fn a_live_core_order_whose_quote_decimals_changed_at_the_head_is_refused() {
    for later in [
        Later {
            decimals: Some(18),
            ..Default::default()
        },
        Later {
            core_wei: Some((8, 10)),
            ..Default::default()
        },
    ] {
        let h = moving_connection(later).await;
        let reference = harness().await;
        let refused = live_on(&h, &reference, "place_limit_order", false, USDC).await;
        let Err(why) = refused else {
            panic!("a changed decimals setting must be refused");
        };
        assert!(why.to_string().contains("changed on the network"), "{why}");
    }
}

/// The conversion price route for a declared reference was not registered at the pinned block and
/// is at the connection's head: refused as a change, not as a missing route.
#[tokio::test]
async fn a_live_core_order_whose_price_route_changed_at_the_head_is_refused() {
    let h = moving_connection(Later {
        route: Some(true),
        ..Default::default()
    })
    .await;
    install(&h, "hyperliquid-perps", Some((REFERENCE, 6)));
    h.chain.lock().unwrap().price = None;
    let reference = harness().await;
    install(&reference, "hyperliquid-perps", Some((REFERENCE, 6)));
    reference.chain.lock().unwrap().price = None;
    let refused = live_on(&h, &reference, "place_limit_order", false, Address::ZERO).await;
    let Err(why) = refused else {
        panic!("a changed price route must be refused");
    };
    assert!(why.to_string().contains("changed on the network"), "{why}");
}

/// Through the HyperCore path: a HyperEVM Safe paused because a reading failed. At send, the fresh
/// reference check agrees, so the pause is cleared, and the reduce-only close then passes its
/// HyperCore risk check at the reference's block.
#[tokio::test]
async fn a_reduce_only_close_after_a_failed_reading_pause_clears_and_passes() {
    use crate::onboard::reference_rpc as rr;
    use crate::onboard::rpc_stub_tests_support as rpc;
    let h = harness().await;
    let state = h.ctx.settings.state_dir();
    let safe = h.cfg.safe;
    rr::record_reading_failure(
        &state,
        "hyperevm",
        safe,
        &rr::SpotOutcome::Agreed,
        "server returned an error response: error code -32603: header not found",
    );
    assert!(rr::divergence(&state, "hyperevm").is_some());
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    // The connection check's own endpoints (HyperEVM).
    let stub = || {
        let s = rpc::state(100, 0x11);
        {
            let mut st = s.lock().unwrap();
            st.chain_id = 999;
            st.owners
                .insert(safe, (vec![Address::repeat_byte(0xa1)], 1));
            st.calls.insert(
                (
                    MODULE,
                    IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
                ),
                Address::ZERO.abi_encode(),
            );
        }
        s
    };
    rr::set_test_references(vec![rpc::serve(stub()).await]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(stub()).await], "configured").unwrap();
    let cleared = rr::confirm_unless_checked_clearing(
        &state,
        "hyperevm",
        Some((&configured, &[])),
        safe,
        MODULE,
        None,
        &[safe],
        Default::default(),
        true,
        false,
    )
    .await
    .unwrap();
    assert!(cleared.is_some_and(|f| f.contains("header not found")));
    assert_eq!(rr::divergence(&state, "hyperevm"), None);
    // The close itself, live, through the HyperCore path.
    let reference = harness().await;
    let close = live_on(&h, &reference, "close_position", false, USDC)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        close.direction,
        Some(crate::policy::engine::Direction::Decrease)
    );
}

/// A live order whose reads a reference confirmed is not marked; one whose reference stops
/// answering mid-way is.
#[tokio::test]
async fn a_live_core_order_is_marked_unconfirmed_only_when_a_read_was_not_confirmed() {
    let run = |h: &Harness, reference: &Harness| {
        let url = reference.ctx.settings.rpc_urls["hyperevm"]
            .primary()
            .unwrap()
            .to_string();
        crate::onboard::reference_rpc::set_test_references(vec![url]);
        let (call, built, sim) = inputs(h, "place_limit_order", false);
        let (ctx, cfg, endpoint) = (h.ctx.clone(), h.cfg.clone(), h.endpoint.clone());
        async move {
            crate::reads::pinned_call::confirming_noted(super::gather_at(
                &ctx, "demo", &cfg, &call, &built, &sim, USDC, &endpoint,
            ))
            .await
        }
    };
    let h = harness().await;
    let reference = harness().await;
    let (risk, unconfirmed) = run(&h, &reference).await;
    risk.unwrap().unwrap();
    assert!(!unconfirmed.unconfirmed, "every read confirmed");
    // It reports the facts it re-read and agreed on, which is all a pause lift may use: the root
    // and the order's own reads.
    assert!(
        unconfirmed.agreed.contains(&super::root_fact(h.cfg.module)),
        "{:?}",
        unconfirmed.agreed
    );
    assert!(unconfirmed.agreed.len() > 1, "{:?}", unconfirmed.agreed);
}

/// The configured connection has a value and the reference says the same read reverts, at the same
/// block. As on the EVM action path, the order is refused (never "unconfirmed, go ahead"), and it
/// is not recorded as a pause: a revert can be the reference's own trouble.
#[tokio::test]
async fn a_live_core_order_whose_price_the_reference_reverts_is_refused() {
    let h = harness().await;
    let reference = harness().await;
    install(&h, "hyperliquid-perps", Some((REFERENCE, 6)));
    install(&reference, "hyperliquid-perps", Some((REFERENCE, 6)));
    h.chain.lock().unwrap().price = Some(usd(1));
    reference.chain.lock().unwrap().price = None;
    let url = reference.ctx.settings.rpc_urls["hyperevm"]
        .primary()
        .unwrap()
        .to_string();
    crate::onboard::reference_rpc::set_test_references(vec![url]);
    let (call, built, sim) = inputs(&h, "place_limit_order", false);
    let (risk, noted) = crate::reads::pinned_call::confirming_noted(super::gather_at(
        &h.ctx,
        "demo",
        &h.cfg,
        &call,
        &built,
        &sim,
        Address::ZERO,
        &h.endpoint,
    ))
    .await;
    match risk {
        Err(Error::PolicyDenied { rule, .. }) => assert_eq!(rule, "core_quote.quote_unpriced"),
        Err(other) => panic!("expected the quote refusal, got {other}"),
        Ok(_) => panic!("a value the reference says reverts must be refused"),
    }
    assert_eq!(noted.contradiction, None, "not proof, so not a pause");
}

/// The reference's answer to the conversion token's `decimals()`:
/// - an empty `0x` where our side has one: refused like a revert, no pause
///   recorded and nothing agreed (a bare `0x` is not proof);
/// - an error that is not a revert: unconfirmed, the order goes ahead;
/// - the same answer: agreed, the order goes ahead.
#[tokio::test]
async fn the_references_decimals_answer_refuses_empty_and_leaves_an_error_unconfirmed() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Answer {
        Empty,
        Error,
        Matching,
    }
    for answer in [Answer::Empty, Answer::Error, Answer::Matching] {
        let h = harness().await;
        let reference = harness().await;
        install(&h, "hyperliquid-perps", Some((REFERENCE, 6)));
        install(&reference, "hyperliquid-perps", Some((REFERENCE, 6)));
        h.chain.lock().unwrap().price = Some(usd(1));
        {
            let mut c = reference.chain.lock().unwrap();
            c.price = Some(usd(1));
            c.empty_decimals = answer == Answer::Empty;
            c.decimals_fail = answer == Answer::Error;
        }
        let url = reference.ctx.settings.rpc_urls["hyperevm"]
            .primary()
            .unwrap()
            .to_string();
        crate::onboard::reference_rpc::set_test_references(vec![url]);
        let (call, built, sim) = inputs(&h, "place_limit_order", false);
        let (risk, noted) = crate::reads::pinned_call::confirming_noted(super::gather_at(
            &h.ctx,
            "demo",
            &h.cfg,
            &call,
            &built,
            &sim,
            Address::ZERO,
            &h.endpoint,
        ))
        .await;
        assert_eq!(
            noted.contradiction, None,
            "{answer:?}: never a recorded pause"
        );
        let decimals = super::decimals_fact(REFERENCE);
        match answer {
            Answer::Empty => {
                match risk {
                    Err(Error::PolicyDenied { rule, .. }) => {
                        assert_eq!(rule, "core_quote.quote_unpriced")
                    }
                    Err(other) => panic!("expected the quote refusal, got {other}"),
                    Ok(_) => panic!("an empty decimals answer must be refused"),
                }
                assert!(!noted.agreed.contains(&decimals), "nothing agreed");
            }
            Answer::Error => {
                assert!(noted.unconfirmed, "{noted:?}");
                if let Err(e) = &risk {
                    panic!("an error leaves it unconfirmed, it goes ahead: {e}");
                }
            }
            Answer::Matching => {
                assert!(noted.agreed.contains(&decimals), "{noted:?}");
                if let Err(e) = &risk {
                    panic!("matching goes ahead: {e}");
                }
            }
        }
    }
}

/// The shape of the full-verdict test above, with the signed G1 document naming only `demo` while a
/// second Safe, `fresh`, is in config. `fresh_set_up`: its setup record exists (the batch was
/// prepared, so it may have executed).
async fn mixed_fleet(h: &mut Harness, fresh_set_up: bool) {
    {
        let mut c = h.chain.lock().unwrap();
        c.market = "HYPE";
        c.route_registered = true;
        c.price = Some(usd(1));
    }
    h.ctx
        .indexer
        .lock()
        .unwrap()
        .insert_snapshot(&crate::indexer::SnapshotRow {
            machine: "demo".into(),
            block: 90,
            ts_unix: chrono::Utc::now().timestamp(),
            nav: "5000.00".into(),
            nav_currency: "USD".into(),
            positions_json: "[]".into(),
            balances_json: "[]".into(),
            guardrails_json: "{}".into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(18),
        })
        .unwrap();
    let mut settings = h.ctx.settings.clone();
    let mut fresh = h.cfg.clone();
    fresh.rootfile = None;
    fresh.safe = Address::repeat_byte(9);
    settings.machines.insert("fresh".into(), fresh);
    let path = h.ctx.mandates.global_mandate_path().to_path_buf();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"demo\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"100000\"\ndaily_deployment = \"1000000\"\n\
         max_protocol_concentration_pct = 50\nmax_position_concentration_pct = 50\n\
         max_perp_leverage = \"5.00\"\n\
         [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"90000\"\nabove_daily = \"900000\"\n",
    )
    .unwrap();
    if fresh_set_up {
        let record = crate::onboard::zero_root_update::binding_path(&settings.state_dir(), "fresh");
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        std::fs::write(record, b"{}").unwrap();
    }
    h.ctx.mandates = Arc::new(crate::policy::MandateRegistry::with_global_path(
        &settings, path,
    ));
    h.ctx.settings = settings;
    // `fresh` runs the same rootfile, so an exit on it can be built.
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hyperliquid-native-orders.root.toml");
    let mut libraries = BTreeMap::new();
    for name in ["demo", "fresh"] {
        let lib = crate::instructions::InstructionLibrary::load(
            &crate::settings::RootfileSource::Local(file.clone()),
        )
        .await
        .unwrap();
        libraries.insert(name.to_string(), lib);
    }
    h.ctx.libraries = Arc::new(libraries);
}

async fn verdict(
    h: &Harness,
    machine: &str,
    name: &str,
    reduce_only: bool,
) -> Result<crate::policy::PolicyResult> {
    let (call, built, sim) = inputs(h, name, reduce_only);
    *TEST_INFO.lock().unwrap() = Some(h.endpoint.clone());
    let r = super::super::policy_for(&h.ctx, machine, &h.cfg, &call, &built, &sim, true).await;
    *TEST_INFO.lock().unwrap() = None;
    r
}

/// A configured Safe whose setup has not started does not freeze the fleet. The covered Safe
/// evaluates normally; the uncovered one cannot act, and if anything asks, it is refused in plain
/// words, never evaluated under limits that do not name it.
#[tokio::test]
async fn a_safe_not_yet_set_up_does_not_freeze_the_fleet() {
    let _info = INFO_LOCK.lock().await;
    let mut h = harness().await;
    mixed_fleet(&mut h, false).await;
    assert_eq!(
        h.ctx.mandates.schema_state(),
        crate::policy::g1_runtime::SchemaState::Global
    );
    let ok = verdict(&h, "demo", "place_limit_order", false)
        .await
        .expect("the covered Safe evaluates");
    assert!(
        matches!(ok.verdict, crate::policy::engine::Verdict::Allow),
        "{:?}",
        ok.verdict
    );
    match verdict(&h, "fresh", "place_limit_order", false).await {
        Err(Error::Config(why)) => {
            assert!(
                why.contains("Sign limits that include the new wallet"),
                "{why}"
            )
        }
        Err(e) => panic!("expected the plain refusal, got {e}"),
        Ok(r) => panic!("an uncovered Safe was evaluated: {:?}", r.verdict),
    }
    assert!(
        super::super::governing_mandate(&h.ctx, "fresh", "OPEN").is_none(),
        "no surface may report G1 as governing a Safe it does not name"
    );
    h.server.abort();
}

/// The new Safe's setup ran before the limits were re-signed, so the fleet is MIXED. Exits run, on
/// any Safe, under the signed fleet rules; anything else is refused with the plain fix.
#[tokio::test]
async fn a_mixed_fleet_still_lets_exits_out() {
    let _info = INFO_LOCK.lock().await;
    let mut h = harness().await;
    mixed_fleet(&mut h, true).await;
    assert!(matches!(
        h.ctx.mandates.schema_state(),
        crate::policy::g1_runtime::SchemaState::Mixed { .. }
    ));
    for machine in ["demo", "fresh"] {
        match verdict(&h, machine, "place_limit_order", false).await {
            Err(Error::Config(why)) => {
                assert!(
                    why.contains("Sign limits that include the new wallet"),
                    "{why}"
                )
            }
            Err(e) => panic!("expected the plain refusal, got {e}"),
            Ok(r) => panic!("an increase ran on a mixed fleet: {:?}", r.verdict),
        }
        for (name, reduce_only) in [("place_limit_order", true), ("close_position", false)] {
            let exit = verdict(&h, machine, name, reduce_only)
                .await
                .unwrap_or_else(|e| panic!("{machine} {name}: an exit was refused: {e}"));
            assert_eq!(exit.classification, "exit");
            assert!(
                matches!(exit.verdict, crate::policy::engine::Verdict::Allow),
                "{machine} {name}: {:?}",
                exit.verdict
            );
        }
    }
    h.server.abort();
}

/// A swap of `TOKEN_IN` into `output`, simulated as the fork would show it.
fn swap_inputs(
    h: &Harness,
    output: Address,
    input_amount: &str,
) -> (CallSpec, BuiltCall, SimulationResult) {
    let token_in = Address::repeat_byte(0x44);
    let (_, built, mut sim) = inputs(h, "place_limit_order", false);
    sim.core_writer = None;
    sim.balance_diffs = vec![
        crate::writes::simulate::BalanceDiff {
            token: format!("{token_in:?}"),
            before: None,
            after: None,
            delta: format!("-{input_amount}"),
        },
        crate::writes::simulate::BalanceDiff {
            token: format!("{output:?}"),
            before: None,
            after: None,
            delta: input_amount.to_string(),
        },
    ];
    let call = CallSpec::Swap {
        quote_id: None,
        order: Some(crate::writes::build::SwapOrderArgs {
            swapper_id: 1,
            input_token: format!("{token_in:?}"),
            output_token: format!("{output:?}"),
            input_amount: input_amount.to_string(),
            min_output_amount: "1".into(),
            data: "0x".into(),
        }),
    };
    (call, built, sim)
}

async fn swap_verdict(
    h: &Harness,
    machine: &str,
    output: Address,
    input_amount: &str,
) -> Result<crate::policy::PolicyResult> {
    let (call, built, sim) = swap_inputs(h, output, input_amount);
    *TEST_INFO.lock().unwrap() = Some(h.endpoint.clone());
    let r = super::super::policy_for(&h.ctx, machine, &h.cfg, &call, &built, &sim, true).await;
    *TEST_INFO.lock().unwrap() = None;
    r
}

fn mixed_refused(r: Result<crate::policy::PolicyResult>) {
    match r {
        Err(Error::Config(why)) => {
            assert!(
                why.contains("Sign limits that include the new wallet"),
                "{why}"
            )
        }
        Err(e) => panic!("expected the mixed-fleet refusal, got {e}"),
        Ok(r) => panic!("ran on a mixed fleet: {} {:?}", r.classification, r.verdict),
    }
}

/// Through the full verdict, on a mixed fleet a swap INTO the accounting token runs under the signed
/// rules and gets the same verdict it gets under Global; a swap into anything else and a
/// receive-only harvest are refused with the plain fix.
#[tokio::test]
async fn a_mixed_fleet_swaps_back_to_the_accounting_token_only() {
    let _info = INFO_LOCK.lock().await;
    let mut h = harness().await;
    mixed_fleet(&mut h, false).await;
    h.chain.lock().unwrap().accounting = USDC;
    // The same swap under Global first: the verdict the normal checks give.
    let global = swap_verdict(&h, "demo", USDC, "1000000")
        .await
        .expect("a swap into the accounting token evaluates under Global");
    assert_eq!(global.classification, "exit");

    let record =
        crate::onboard::zero_root_update::binding_path(&h.ctx.settings.state_dir(), "fresh");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(record, b"{}").unwrap();
    assert!(matches!(
        h.ctx.mandates.schema_state(),
        crate::policy::g1_runtime::SchemaState::Mixed { .. }
    ));

    let mixed = swap_verdict(&h, "demo", USDC, "1000000")
        .await
        .expect("D4: a swap into the accounting token runs on a mixed fleet");
    assert_eq!(mixed.classification, "exit");
    assert_eq!(
        serde_json::to_value(&mixed.verdict).unwrap(),
        serde_json::to_value(&global.verdict).unwrap(),
        "the same checks decide it as under Global"
    );
    assert_eq!(mixed.rules_evaluated, global.rules_evaluated);

    // Into anything else: an increase, refused.
    mixed_refused(swap_verdict(&h, "demo", Address::repeat_byte(0x45), "1000000").await);

    h.server.abort();
}

/// A call decided under Global (and so possibly queued for review and approved) is re-decided by
/// `policy_for` when it runs (`run_confirmed` and the chat-approval recheck both call it), and is
/// refused once the fleet turned mixed, unless it is an exit.
#[tokio::test]
async fn an_increase_decided_before_the_fleet_turned_mixed_is_refused_after() {
    let _info = INFO_LOCK.lock().await;
    let mut h = harness().await;
    mixed_fleet(&mut h, false).await;
    let before = verdict(&h, "demo", "place_limit_order", false)
        .await
        .expect("decided under Global");
    assert_eq!(before.classification, "increase");
    let record =
        crate::onboard::zero_root_update::binding_path(&h.ctx.settings.state_dir(), "fresh");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(record, b"{}").unwrap();
    mixed_refused(verdict(&h, "demo", "place_limit_order", false).await);
    h.server.abort();
}

const LOWER_KEY: &str = "0xabcdef0000000000000000000000000000000001";
const CHECKSUM_NAME: &str = "0xABCDEF0000000000000000000000000000000001";

/// The shape above plus a second, set-up Safe whose config key is a lower-case address. The signed
/// document names `demo` and `named`. The second Safe already deployed `spent_usd` today.
async fn fleet_with_second(h: &mut Harness, named: &[&str], spent_usd: u64) {
    {
        let mut c = h.chain.lock().unwrap();
        c.market = "HYPE";
        c.route_registered = true;
        c.price = Some(usd(1));
    }
    let now = chrono::Utc::now().timestamp();
    for machine in ["demo", LOWER_KEY] {
        h.ctx
            .indexer
            .lock()
            .unwrap()
            .insert_snapshot(&crate::indexer::SnapshotRow {
                machine: machine.into(),
                block: 90,
                ts_unix: now,
                nav: "5000000.00".into(),
                nav_currency: "USD".into(),
                positions_json: "[]".into(),
                balances_json: "[]".into(),
                guardrails_json: "{}".into(),
                warnings_json: "[]".into(),
                nav_decimals: Some(18),
            })
            .unwrap();
    }
    h.ctx
        .indexer
        .lock()
        .unwrap()
        .record_spend(&crate::indexer::SpendRow {
            machine: LOWER_KEY.into(),
            ts_unix: now,
            kind: "increase".into(),
            notional_raw: usd(spent_usd).to_string(),
            ref_id: "second-today".into(),
            recipient: None,
        })
        .unwrap();
    let mut settings = h.ctx.settings.clone();
    let mut second = h.cfg.clone();
    second.safe = Address::repeat_byte(8);
    settings.machines.insert(LOWER_KEY.into(), second);
    let path = h.ctx.mandates.global_mandate_path().to_path_buf();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        format!(
            "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"demo\", {}]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"100000\"\ndaily_deployment = \"1000000\"\n\
             max_protocol_concentration_pct = 50\nmax_position_concentration_pct = 50\n\
             max_perp_leverage = \"5.00\"\n\
             [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"90000\"\nabove_daily = \"900000\"\n",
            named
                .iter()
                .map(|n| format!("\"{n}\""))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    )
    .unwrap();
    h.ctx.mandates = Arc::new(crate::policy::MandateRegistry::with_global_path(
        &settings, path,
    ));
    h.ctx.settings = settings;
}

fn denied_rule(r: Result<crate::policy::PolicyResult>) -> String {
    match r {
        Ok(r) => match &r.verdict {
            crate::policy::engine::Verdict::Deny { rule, .. } => rule.clone(),
            other => panic!("expected a refusal, got {other:?}"),
        },
        Err(e) => panic!("expected a policy refusal, got {e}"),
    }
}

/// Limits naming a Safe by checksum address cover the Safe configured under the lower-case key, AND
/// its spend counts in the global daily cap: an increase that breaches the cap only because of that
/// Safe's spend is refused by the cap itself.
#[tokio::test]
async fn a_checksum_named_safe_counts_in_the_global_caps() {
    let _info = INFO_LOCK.lock().await;
    let mut h = harness().await;
    fleet_with_second(&mut h, &[CHECKSUM_NAME], 999_999).await;
    assert_eq!(
        h.ctx.mandates.schema_state(),
        crate::policy::g1_runtime::SchemaState::Global
    );
    assert_eq!(
        denied_rule(verdict(&h, "demo", "place_limit_order", false).await),
        "caps.daily_deployment"
    );
    h.server.abort();
}

/// A governed Safe with no config entry is not skipped: its ledger is read by the signed name.
/// `ghost` spent today with no recorded scale, so the aggregate is incomplete and increases are
/// refused.
#[tokio::test]
async fn a_governed_safe_with_no_config_entry_fails_the_global_caps_closed() {
    let _info = INFO_LOCK.lock().await;
    let mut h = harness().await;
    h.ctx
        .indexer
        .lock()
        .unwrap()
        .record_spend(&crate::indexer::SpendRow {
            machine: "ghost".into(),
            ts_unix: chrono::Utc::now().timestamp(),
            kind: "increase".into(),
            notional_raw: usd(5).to_string(),
            ref_id: "ghost-today".into(),
            recipient: None,
        })
        .unwrap();
    fleet_with_second(&mut h, &[LOWER_KEY, "ghost"], 0).await;
    assert_eq!(
        h.ctx.mandates.schema_state(),
        crate::policy::g1_runtime::SchemaState::Global
    );
    let g = h.ctx.mandates.active_global().unwrap();
    let spend = super::super::global_counters_for(&h.ctx, &g).unwrap();
    assert!(spend.is_incomplete(), "{:?}", spend.unscalable);
    let rule = denied_rule(verdict(&h, "demo", "place_limit_order", false).await);
    assert!(!rule.is_empty());
    h.server.abort();
}

/// The signed limits still name `gone`, a Safe removed from this computer's config. Its ledger is
/// still here, read by the signed name. `gone_snapshot`: `None` = no snapshot (no accounting
/// scale). No concentration caps, so the daily cap is what decides.
async fn fleet_with_removed(h: &mut Harness, gone_spent_usd: u64, gone_snapshot: bool) {
    {
        let mut c = h.chain.lock().unwrap();
        c.market = "HYPE";
        c.route_registered = true;
        c.price = Some(usd(1));
    }
    let now = chrono::Utc::now().timestamp();
    let snapshots: &[&str] = if gone_snapshot {
        &["demo", "gone"]
    } else {
        &["demo"]
    };
    for machine in snapshots {
        h.ctx
            .indexer
            .lock()
            .unwrap()
            .insert_snapshot(&crate::indexer::SnapshotRow {
                machine: (*machine).into(),
                block: 90,
                ts_unix: now,
                nav: "5000000.00".into(),
                nav_currency: "USD".into(),
                positions_json: "[]".into(),
                balances_json: "[]".into(),
                guardrails_json: "{}".into(),
                warnings_json: "[]".into(),
                nav_decimals: Some(18),
            })
            .unwrap();
    }
    if gone_spent_usd > 0 {
        h.ctx
            .indexer
            .lock()
            .unwrap()
            .record_spend(&crate::indexer::SpendRow {
                machine: "gone".into(),
                ts_unix: now,
                kind: "increase".into(),
                notional_raw: usd(gone_spent_usd).to_string(),
                ref_id: "gone-today".into(),
                recipient: None,
            })
            .unwrap();
    }
    let path = h.ctx.mandates.global_mandate_path().to_path_buf();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"demo\", \"gone\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"100000\"\ndaily_deployment = \"1000000\"\n\
         max_perp_leverage = \"5.00\"\n\
         [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"90000\"\nabove_daily = \"900000\"\n",
    )
    .unwrap();
    h.ctx.mandates = Arc::new(crate::policy::MandateRegistry::with_global_path(
        &h.ctx.settings,
        path,
    ));
    assert_eq!(
        h.ctx.mandates.schema_state(),
        crate::policy::g1_runtime::SchemaState::Global
    );
}

/// A Safe removed from config but still named by the signed limits keeps counting: its rolling 24 h
/// spend is read from the ledger by its signed name, at its last recorded scale. Its spend alone
/// pushes this increase over the global daily cap, and the cap itself refuses it, not an
/// "accounting scale" gap.
#[tokio::test]
async fn a_removed_safe_still_named_counts_in_the_global_caps() {
    let _info = INFO_LOCK.lock().await;
    let mut h = harness().await;
    fleet_with_removed(&mut h, 999_999, true).await;
    let g = h.ctx.mandates.active_global().unwrap();
    let spend = super::super::global_counters_for(&h.ctx, &g).unwrap();
    assert!(!spend.is_incomplete(), "{:?}", spend.unscalable);
    assert!(
        spend.per_safe.iter().any(|(s, _)| s == "gone"),
        "{:?}",
        spend.per_safe
    );
    assert_eq!(
        denied_rule(verdict(&h, "demo", "place_limit_order", false).await),
        "caps.daily_deployment"
    );
    h.server.abort();
}

/// An idle removed Safe (no spend in the window) contributes zero, at any scale: it blocks nothing.
#[tokio::test]
async fn an_idle_removed_safe_blocks_nothing() {
    let _info = INFO_LOCK.lock().await;
    let mut h = harness().await;
    fleet_with_removed(&mut h, 0, false).await;
    let g = h.ctx.mandates.active_global().unwrap();
    let spend = super::super::global_counters_for(&h.ctx, &g).unwrap();
    assert!(!spend.is_incomplete(), "{:?}", spend.unscalable);
    h.server.abort();
}

/// A removed Safe that spent today but whose spend can't be read at a known scale: increases fail
/// closed with the plain reason, not "no recorded accounting scale".
#[tokio::test]
async fn a_removed_safe_whose_spend_is_unreadable_fails_closed_in_plain_words() {
    let _info = INFO_LOCK.lock().await;
    let mut h = harness().await;
    fleet_with_removed(&mut h, 10, false).await;
    let g = h.ctx.mandates.active_global().unwrap();
    let spend = super::super::global_counters_for(&h.ctx, &g).unwrap();
    assert_eq!(
        spend.unscalable,
        vec![crate::policy::g1_runtime::REMOVED_SAFE_STILL_SIGNED.to_string()]
    );
    match verdict(&h, "demo", "place_limit_order", false).await {
        Ok(r) => match &r.verdict {
            crate::policy::engine::Verdict::Deny {
                rule,
                explanation,
                remediation,
            } => {
                assert_eq!(rule, "caps.daily_deployment.unevaluable");
                let next = remediation.as_deref().unwrap_or_default();
                assert!(next.contains("without the removed wallet"), "{next}");
                assert!(
                    explanation.contains(
                        "Your signed limits still include a wallet this computer no longer \
                         has; sign limits without it to continue"
                    ),
                    "{explanation}"
                );
                assert!(
                    !explanation.contains("no recorded accounting scale"),
                    "{explanation}"
                );
            }
            other => panic!("expected a refusal, got {other:?}"),
        },
        Err(e) => panic!("expected a policy refusal, got {e}"),
    }
    h.server.abort();
}

const PREDICTED_LATER: Address = Address::repeat_byte(0xa9);

/// The signed limits name `later`, signed before it was created (a predicted entry), beside the
/// configured `demo`.
async fn fleet_with_predicted(h: &mut Harness, later_spent_usd: u64) {
    fleet_with_predicted_caps(h, later_spent_usd, false, "").await;
}

/// [`fleet_with_predicted`], with `later` created by this install's setup
/// first (`created`) and extra global caps.
async fn fleet_with_predicted_caps(
    h: &mut Harness,
    later_spent_usd: u64,
    created: bool,
    caps: &str,
) {
    fleet_with_removed(h, 0, false).await;
    if later_spent_usd > 0 {
        h.ctx
            .indexer
            .lock()
            .unwrap()
            .record_spend(&crate::indexer::SpendRow {
                machine: "later".into(),
                ts_unix: chrono::Utc::now().timestamp(),
                kind: "increase".into(),
                notional_raw: usd(later_spent_usd).to_string(),
                ref_id: "later-today".into(),
                recipient: None,
            })
            .unwrap();
    }
    let mut doc = crate::policy::global::parse_global(&format!(
        "[mandate]\nschema = \"g1\"\nversion = 2\nsafes = [\"demo\", \"later\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"100000\"\ndaily_deployment = \"1000000\"\n\
         max_perp_leverage = \"5.00\"\n{caps}\
         [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"90000\"\nabove_daily = \"900000\"\n",
    ))
    .unwrap();
    if created {
        crate::onboard::quick_setup::Store::new(h.ctx.settings.state_dir().join("quick-setup"))
            .put(&crate::onboard::quick_setup::Receipt {
                state: crate::onboard::quick_setup::QuickSetupState::SafeDeployed,
                chain: "hyperevm".into(),
                predicted: Some(PREDICTED_LATER),
                actual: Some(PREDICTED_LATER),
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
    }
    doc.overlay_scope = Some(
        crate::policy::overlay_scope::OverlayScope::from_settings(
            &["demo".into()],
            &h.ctx.settings,
        )
        .unwrap()
        .with_predicted([(
            "later".to_string(),
            crate::policy::overlay_scope::SafeBinding {
                chain: "hyperevm".into(),
                chain_id: 999,
                safe: PREDICTED_LATER,
                predicted: true,
            },
        )])
        .unwrap(),
    );
    let path = h.ctx.mandates.global_mandate_path().to_path_buf();
    std::fs::write(&path, toml::to_string_pretty(&doc).unwrap()).unwrap();
    h.ctx.mandates = Arc::new(crate::policy::MandateRegistry::with_global_path(
        &h.ctx.settings,
        path,
    ));
    assert_eq!(
        h.ctx.mandates.schema_state(),
        crate::policy::g1_runtime::SchemaState::Global
    );
}

/// A Safe signed before it was created and never created contributes zero to the fleet's 24 h
/// total, blocks nothing, and never reads as a removed Safe.
#[tokio::test]
async fn a_predicted_safe_never_created_contributes_zero_and_blocks_nothing() {
    let _info = INFO_LOCK.lock().await;
    let mut h = harness().await;
    fleet_with_predicted(&mut h, 0).await;
    let g = h.ctx.mandates.active_global().unwrap();
    assert_eq!(g.mandate.safes, ["demo"]);
    let spend = super::super::global_counters_for(&h.ctx, &g).unwrap();
    assert!(!spend.is_incomplete(), "{:?}", spend.unscalable);
    assert!(!spend.per_safe.iter().any(|(s, _)| s == "later"));
    if let Ok(r) = verdict(&h, "demo", "place_limit_order", false).await
        && let crate::policy::engine::Verdict::Deny { rule, .. } = &r.verdict
    {
        assert!(
            rule != crate::policy::overlay_scope::RULE
                && rule != "caps.daily_deployment.unevaluable"
                && !rule.starts_with("global.nav"),
            "{rule}"
        );
    }
    h.server.abort();
}

/// Fail closed: should the ledger hold spend under that name after all (it
/// was created, used, then removed from config), the total is incomplete
/// exactly as for any removed Safe.
#[tokio::test]
async fn a_predicted_safe_with_spend_but_no_config_fails_closed() {
    let _info = INFO_LOCK.lock().await;
    let mut h = harness().await;
    fleet_with_predicted(&mut h, 10).await;
    let g = h.ctx.mandates.active_global().unwrap();
    let spend = super::super::global_counters_for(&h.ctx, &g).unwrap();
    assert_eq!(
        spend.unscalable,
        vec![crate::policy::g1_runtime::REMOVED_SAFE_STILL_SIGNED.to_string()]
    );
    h.server.abort();
}

/// A predicted Safe that was created (this install's setup recorded it) and then left config reads
/// exactly as a removed Safe: it stays in the governed list, so its missing reading refuses
/// increases under a concentration cap, long after its last spend. Never created, the same
/// document blocks nothing on its account.
#[tokio::test]
async fn a_predicted_safe_created_then_removed_reads_as_removed() {
    let _info = INFO_LOCK.lock().await;
    let caps = "max_protocol_concentration_pct = 50\nmax_position_concentration_pct = 50\n";
    let mut h = harness().await;
    fleet_with_predicted_caps(&mut h, 0, true, caps).await;
    let g = h.ctx.mandates.active_global().unwrap();
    assert_eq!(g.mandate.safes, ["demo", "later"]);
    assert!(g.overlay_scope.as_ref().unwrap().pending.is_empty());
    let created_rule = denied_rule(verdict(&h, "demo", "place_limit_order", false).await);
    h.server.abort();

    let mut h = harness().await;
    fleet_with_predicted_caps(&mut h, 0, false, caps).await;
    let g = h.ctx.mandates.active_global().unwrap();
    assert_eq!(g.mandate.safes, ["demo"]);
    if let Ok(r) = verdict(&h, "demo", "place_limit_order", false).await
        && let crate::policy::engine::Verdict::Deny { rule, .. } = &r.verdict
    {
        assert_ne!(
            rule, &created_rule,
            "never created: not refused on its account"
        );
    }
    h.server.abort();
}

/// Once a Safe the limits named before it existed is created, its module's accounting currency must
/// be the one the limits were signed in. Unrecorded or different: increases on it refuse in plain
/// words (exits keep running, as on a mixed fleet).
#[tokio::test]
async fn a_created_safe_counting_in_another_currency_is_not_covered() {
    let _info = INFO_LOCK.lock().await;
    let mut h = harness().await;
    fleet_with_removed(&mut h, 0, false).await;
    let mut doc = crate::policy::global::parse_global(
        "[mandate]\nschema = \"g1\"\nversion = 2\nsafes = [\"demo\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"100000\"\ndaily_deployment = \"1000000\"\n\
         max_perp_leverage = \"5.00\"\n\
         [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"90000\"\nabove_daily = \"900000\"\n",
    )
    .unwrap();
    let mut scope = crate::policy::overlay_scope::OverlayScope::from_settings(
        &["demo".into()],
        &h.ctx.settings,
    )
    .unwrap();
    scope.safes.get_mut("demo").unwrap().predicted = true;
    scope.version = crate::policy::overlay_scope::PREDICTED_SCOPE_VERSION;
    doc.overlay_scope = Some(scope);
    let path = h.ctx.mandates.global_mandate_path().to_path_buf();
    std::fs::write(&path, toml::to_string_pretty(&doc).unwrap()).unwrap();
    h.ctx.mandates = Arc::new(crate::policy::MandateRegistry::with_global_path(
        &h.ctx.settings,
        path,
    ));
    // Both answers are "not covered": the currency read on Orbit's reference
    // connection differs from what was signed (sign again), or it couldn't
    // be read (try again). Either way only withdrawals and exits run.
    let refused = |r: &Result<crate::policy::PolicyResult>| {
        matches!(r, Err(e) if {
            let e = e.to_string();
            e == crate::onboard::setup_approval::CURRENCY_DIFFERS
                || e == crate::onboard::setup_approval::CURRENCY_CHECK_UNREADABLE
        })
    };
    // No reference connection answers in this test (set explicitly, so a
    // stub another test left on this thread can't leak in).
    crate::onboard::reference_rpc::set_test_references(Vec::new());
    // Nothing recorded about the signed currency: not covered.
    assert!(refused(
        &verdict(&h, "demo", "place_limit_order", false).await
    ));
    // Recorded, but the Safe's currency can't be read on Orbit's reference
    // connection (none answers here): not covered, never assumed.
    let state = h.ctx.settings.state_dir();
    let k = alloy::primitives::B256::repeat_byte(2);
    crate::onboard::setup_approval::record_denomination(&state, 2, k, "0xa2", "usd-reference")
        .unwrap();
    assert!(refused(
        &verdict(&h, "demo", "place_limit_order", false).await
    ));
    // First setup's "unknown": the first Safe evaluated never sets it.
    crate::onboard::setup_approval::record_denomination(
        &state,
        2,
        k,
        "0xa2",
        crate::onboard::setup_approval::UNKNOWN_DENOMINATION,
    )
    .unwrap();
    assert!(refused(
        &verdict(&h, "demo", "place_limit_order", false).await
    ));
    h.server.abort();
}

/// Triage item 3: an internal bridge (to a network the limits govern) leaves the daily cap. A
/// Safe counting in US dollars (18 decimals) bridges 6-decimal USDC: what is left out is that
/// send's own charge, in the Safe's units, while it is in flight and after it arrives; a send that
/// was refunded counts as any spend does.
#[tokio::test]
async fn an_internal_bridge_leaves_the_daily_cap_by_its_own_charge_and_stays_out_after_arrival() {
    let _info = INFO_LOCK.lock().await;
    let mut h = harness().await;
    fleet_with_second(&mut h, &[LOWER_KEY], 0).await;
    let now = chrono::Utc::now().timestamp();
    let chain_id = crate::chain::chain_id_for(&h.cfg.chain).unwrap();
    let spend = |ref_id: &str, kind: &str, dollars: u64| crate::indexer::SpendRow {
        machine: "demo".into(),
        ts_unix: now,
        kind: kind.into(),
        notional_raw: usd(dollars).to_string(),
        ref_id: ref_id.into(),
        recipient: None,
    };
    // M5: internal means this same Safe's own address on a governed network.
    let own = h.cfg.safe.to_string();
    let bridge_to = |status: &str, recipient: &str| {
        let p: crate::bridges::PendingBridge = serde_json::from_value(serde_json::json!({
            "bridge":"cctp_v2","bridge_id":3,"source_chain":"base","dest_chain":"other","dest_chain_id":chain_id,
            "input_token":"0x0303030303030303030303030303030303030303","output_token":"0x0404040404040404040404040404040404040404",
            "input_amount":"50000000","min_output_amount":"50000000","output_amount":"50000000",
            "recipient":recipient,"sent_unix":1,"state":"sent"})).unwrap();
        crate::indexer::store::OperationRow {
            id: "op-bridge".into(),
            machine: "demo".into(),
            kind: "bridge".into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: None,
            detail_json: serde_json::to_string(&p).unwrap(),
            created_unix: now,
            updated_unix: now,
        }
    };
    let bridge = |status: &str| bridge_to(status, &own);
    {
        let g = h.ctx.indexer.lock().unwrap();
        g.record_spend(&spend("op-bridge", "increase", 50)).unwrap();
        g.record_spend(&spend("other-deposit", "increase", 7))
            .unwrap();
        g.record_operation(&bridge("pending")).unwrap();
    }
    let demo = |h: &Harness| {
        let g = h.ctx.mandates.active_global().unwrap();
        let s = super::super::global_counters_for(&h.ctx, &g).unwrap();
        (
            s.per_safe
                .iter()
                .find(|(n, _)| n == "demo")
                .map(|(_, v)| v.clone())
                .unwrap(),
            s.excluded_internal,
        )
    };
    let (spent, excluded) = demo(&h);
    assert_eq!(spent.parse::<f64>().unwrap(), 7.0, "in flight: {spent}");
    assert_eq!(excluded, vec!["op-bridge".to_string()]);
    // Arrived: still left out.
    h.ctx
        .indexer
        .lock()
        .unwrap()
        .record_operation(&bridge("executed"))
        .unwrap();
    let (spent, _) = demo(&h);
    assert_eq!(spent.parse::<f64>().unwrap(), 7.0, "arrived: {spent}");
    // Refunded: not an internal transfer; its charge counts as recorded.
    h.ctx
        .indexer
        .lock()
        .unwrap()
        .record_operation(&bridge("refunded"))
        .unwrap();
    let (spent, excluded) = demo(&h);
    assert_eq!(spent.parse::<f64>().unwrap(), 57.0, "refunded: {spent}");
    assert!(excluded.is_empty());
    // M5: a bridge to a governed network but an outside recipient counts in full.
    h.ctx
        .indexer
        .lock()
        .unwrap()
        .record_operation(&bridge_to(
            "pending",
            "0x2222222222222222222222222222222222222222",
        ))
        .unwrap();
    let (spent, excluded) = demo(&h);
    assert_eq!(
        spent.parse::<f64>().unwrap(),
        57.0,
        "outside recipient: {spent}"
    );
    assert!(excluded.is_empty());
    h.server.abort();
}

/// Review T4 (M5): two bridges that are not internal count in full: one to another configured Safe
/// the limits don't govern, one to this Safe's own address on a network where no governed Safe is.
#[tokio::test]
async fn a_bridge_outside_the_governed_safes_counts_in_full() {
    let _info = INFO_LOCK.lock().await;
    let mut h = harness().await;
    // The second Safe is configured but not named in the limits.
    fleet_with_second(&mut h, &[], 0).await;
    let now = chrono::Utc::now().timestamp();
    let chain_id = crate::chain::chain_id_for(&h.cfg.chain).unwrap();
    let elsewhere = if chain_id == 424_242 {
        424_243
    } else {
        424_242
    };
    let bridge_to = |id: &str, dest_chain_id: u64, recipient: Address| {
        let p: crate::bridges::PendingBridge = serde_json::from_value(serde_json::json!({
            "bridge":"cctp_v2","bridge_id":3,"source_chain":"base","dest_chain":"other","dest_chain_id":dest_chain_id,
            "input_token":"0x0303030303030303030303030303030303030303","output_token":"0x0404040404040404040404040404040404040404",
            "input_amount":"50000000","min_output_amount":"50000000","output_amount":"50000000",
            "recipient":recipient.to_string(),"sent_unix":1,"state":"sent"})).unwrap();
        crate::indexer::store::OperationRow {
            id: id.into(),
            machine: "demo".into(),
            kind: "bridge".into(),
            status: "pending".into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: None,
            detail_json: serde_json::to_string(&p).unwrap(),
            created_unix: now,
            updated_unix: now,
        }
    };
    let spend = |ref_id: &str| crate::indexer::SpendRow {
        machine: "demo".into(),
        ts_unix: now,
        kind: "increase".into(),
        notional_raw: usd(50).to_string(),
        ref_id: ref_id.into(),
        recipient: None,
    };
    {
        let g = h.ctx.indexer.lock().unwrap();
        g.record_spend(&spend("to-ungoverned")).unwrap();
        g.record_operation(&bridge_to(
            "to-ungoverned",
            chain_id,
            Address::repeat_byte(8),
        ))
        .unwrap();
        g.record_spend(&spend("own-elsewhere")).unwrap();
        g.record_operation(&bridge_to("own-elsewhere", elsewhere, h.cfg.safe))
            .unwrap();
    }
    let g = h.ctx.mandates.active_global().unwrap();
    let s = super::super::global_counters_for(&h.ctx, &g).unwrap();
    let spent = s
        .per_safe
        .iter()
        .find(|(n, _)| n == "demo")
        .map(|(_, v)| v.clone())
        .unwrap();
    assert_eq!(spent.parse::<f64>().unwrap(), 100.0, "both count: {spent}");
    assert!(s.excluded_internal.is_empty(), "{:?}", s.excluded_internal);
    h.server.abort();
}

/// A declared Hyperliquid transfer simulated without the fork (a fallback to eth_call captures no
/// CoreWriter actions) is refused as untested and retryable, never read as "no transfer"; the
/// same call simulated on the fork passes this rule, and a HyperEVM deposit is untouched.
#[tokio::test]
async fn a_core_transfer_simulated_without_the_fork_is_refused() {
    use crate::pipeline::core_transfer::{CORE_TRANSFER_NOT_TESTED, gather, refusal_next};
    let h = harness().await;
    let (_, _, forked) = inputs(&h, "place_limit_order", false);
    let mut fallback = forked.clone();
    fallback.backend = "eth_call".into();
    fallback.core_writer = None;
    let mut no_transfer = forked.clone();
    no_transfer.core_writer = Some(crate::writes::corewriter::CoreWriterEvidence {
        dropped_ours: false,
        account: h.cfg.safe,
        actions: vec![],
        complete: true,
    });
    let lib = h.ctx.lib("demo").unwrap();
    let call = |verb: &str| CallSpec::Harvest {
        action: lib
            .iter()
            .find(|a| a.action == verb)
            .unwrap_or_else(|| panic!("fixture has {verb}"))
            .qualified_name
            .clone(),
        params: serde_json::from_value(json!({"amount": "100000000"})).unwrap(),
        swap_orders: vec![],
    };
    for verb in [
        "withdraw_usdc_to_evm",
        "transfer_usdc_perp_to_spot",
        "transfer_usdc_spot_to_perp",
    ] {
        match gather(&h.ctx, "demo", &h.cfg, &call(verb), &fallback).await {
            Err(crate::Error::CoreTransferRefused {
                reason_code,
                message,
                ..
            }) => {
                assert_eq!(reason_code, CORE_TRANSFER_NOT_TESTED, "{verb}");
                assert!(message.contains("Nothing was sent"), "{verb}: {message}");
            }
            other => panic!("{verb}: a fallback sim must be refused, got {other:?}"),
        }
        let mut evidence_missing = forked.clone();
        evidence_missing.core_writer = None;
        assert!(
            gather(&h.ctx, "demo", &h.cfg, &call(verb), &evidence_missing)
                .await
                .is_err(),
            "{verb}: a fork sim without a capture is refused too"
        );
        assert!(
            gather(&h.ctx, "demo", &h.cfg, &call(verb), &no_transfer)
                .await
                .unwrap()
                .is_none(),
            "{verb}: with the fork's capture this rule does not refuse"
        );
    }
    assert_eq!(refusal_next(CORE_TRANSFER_NOT_TESTED).1, Some(true));
    assert!(
        gather(
            &h.ctx,
            "demo",
            &h.cfg,
            &call("deposit_usdc_for_perp"),
            &fallback
        )
        .await
        .unwrap()
        .is_none(),
        "a HyperEVM deposit is not a CoreWriter transfer"
    );
    h.server.abort();
}

#[path = "signed_recipient_tests.rs"]
mod signed_recipient_tests;
