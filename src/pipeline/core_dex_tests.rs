//! HIP-3 decode, the declared-dex rules and the dex-named Info reads, against
//! stubs. No chain.
use super::*;
use axum::{Json, Router, routing::post};

fn block() -> HyperliquidBlock {
    crate::packages::hip3_block_tests::sample()
        .chain_section(999)
        .unwrap()
        .hyperliquid
        .clone()
        .unwrap()
}

/// xyz:NVDA: CoreWriter action 1 with asset 110002, as proven live on 2 Dec.
fn nvda_order(reduce_only: bool) -> Vec<u8> {
    let mut bytes = vec![1, 0, 0, 1];
    bytes.extend(
        CoreLimitOrder {
            asset: 110_002,
            isBuy: true,
            limitPx: 180_00000000,
            sz: 1_00000000,
            reduceOnly: reduce_only,
            tif: 3,
            // "CLOID" << 32 | asset << 4 | slot
            cloid: (u128::from_be_bytes(*b"\0\0\0\0\0\0\0\0\0\0\0CLOID") << 32)
                | (110_002u128 << 4),
        }
        .abi_encode(),
    );
    bytes
}

#[test]
fn hip3_orders_decode_and_only_a_declared_listed_market_passes() {
    let o = order(&nvda_order(false)).expect("a HIP-3 asset id decodes");
    assert_eq!(o.asset, 110_002);
    assert_eq!(
        o.cloid >> 32,
        u128::from_be_bytes(*b"\0\0\0\0\0\0\0\0\0\0\0CLOID")
    );
    assert_eq!((o.cloid >> 4) & 0x0fff_ffff, 110_002);
    let b = block();
    assert_eq!(order_dex(110_002, Some(&b)).unwrap(), 1);
    assert_eq!(order_dex(159, Some(&b)).unwrap(), 0);
    assert_eq!(
        order_dex(159, None).unwrap(),
        0,
        "the default dex needs no block"
    );
    // No block: HIP-3 stays refused, exactly as before.
    assert!(order_dex(110_002, None).is_err());
    // A declared dex but an unlisted market.
    assert!(order_dex(110_005, Some(&b)).is_err());
    // An undeclared dex.
    assert!(order_dex(120_000, Some(&b)).is_err());
    // Spot never decodes as a perp order.
    let mut spot = nvda_order(false);
    spot[4 + 28..4 + 32].copy_from_slice(&10_107u32.to_be_bytes());
    assert!(order(&spot).is_err());
}

/// Security review on #39: an id between 100000 and 110000 reads as no dex at all, never as the
/// default dex, and an id on an undeclared dex decodes for nobody.
#[test]
fn asset_ids_decode_only_inside_their_dex_range_and_on_a_declared_dex() {
    let b = block();
    let with = |asset: u32| {
        let mut bytes = nvda_order(false);
        bytes[4 + 28..4 + 32].copy_from_slice(&asset.to_be_bytes());
        bytes
    };
    for (asset, dex) in [
        (9_999, Some(0)),
        (10_000, None),
        (100_005, None),
        (109_999, None),
        (110_000, Some(1)),
        (110_002, Some(1)),
        (120_000, None),
    ] {
        assert_eq!(decoded_dex(asset, Some(&b)), dex, "{asset}");
        assert_eq!(cancel_dex(asset, Some(&b)), dex, "{asset}");
    }
    // The shape decode refuses every id that is no perp id.
    for asset in [10_000, 100_005, 109_999] {
        assert!(order(&with(asset)).is_err(), "{asset}");
    }
    assert!(order(&with(9_999)).is_ok());
    assert!(order(&with(110_000)).is_ok());
    // A listed market on dex 1 passes; the same id with no block, or on undeclared dex 2, does not.
    assert_eq!(order_dex(110_002, Some(&b)).unwrap(), 1);
    assert!(order_dex(110_002, None).is_err());
    assert!(order_dex(120_002, Some(&b)).is_err());
    assert_eq!(decoded_dex(120_002, Some(&b)), None);
    assert_eq!(decoded_dex(120_002, None), None);
}

#[test]
fn cancels_reach_any_declared_dex_and_no_other() {
    let b = block();
    assert_eq!(cancel_dex(3, None), Some(0));
    assert_eq!(cancel_dex(110_005, Some(&b)), Some(1));
    assert_eq!(cancel_dex(110_005, None), None);
    assert_eq!(cancel_dex(120_000, Some(&b)), None);
    assert_eq!(cancel_dex(10_107, Some(&b)), None);
}

#[test]
fn asset_index_dex_and_undeclared_ranges() {
    assert_eq!(index_in_dex(110_002, 1), Some(2));
    assert_eq!(index_in_dex(110_002, 2), None);
    assert_eq!(index_in_dex(159, 0), Some(159));
    let declared = declared_dexes(Some(&block()));
    assert_eq!(declared, [0, 1].into());
    assert_eq!(undeclared(4, &declared), vec![2, 3]);
    assert_eq!(undeclared(1, &declared), Vec::<u32>::new());
    assert_eq!(declared_dexes(None), [0].into());
    assert_eq!(undeclared(3, &declared_dexes(None)), vec![1, 2]);
}

#[test]
fn names_come_from_perp_dexs() {
    let dexs = json!([null, {"name":"xyz"}, {"name":"flx"}]);
    assert_eq!(
        names_from(&dexs, &[0, 1].into()).unwrap(),
        vec![(0, String::new()), (1, "xyz".into())]
    );
    assert!(names_from(&dexs, &[0, 7].into()).is_err());
    assert!(names_from(&json!([{"name":"xyz"}]), &[0].into()).is_err());
}

fn ctxs() -> Value {
    json!([
        {"universe": [
            {"name":"xyz:XYZ100","szDecimals":4,"maxLeverage":30},
            {"name":"xyz:TSLA","szDecimals":3,"maxLeverage":20},
            {"name":"xyz:NVDA","szDecimals":3,"maxLeverage":10},
            {"name":"xyz:ISO","szDecimals":2,"maxLeverage":5,"marginMode":"strictIsolated"}
        ], "collateralToken": 0},
        [
            {"markPx":"25000.0","oraclePx":"25001.5"},
            {"markPx":"400.1","oraclePx":"400.0"},
            {"markPx":"180.12","oraclePx":"180.10"},
            {"markPx":"1.5","oraclePx":"1.5"}
        ]
    ])
}

#[test]
fn a_hip3_market_and_its_mark_come_from_meta_and_asset_ctxs() {
    let m = dex_market(&ctxs(), 2).unwrap();
    assert_eq!(m.info.coin, "xyz:NVDA");
    assert_eq!(m.info.szDecimals, 3);
    assert!(!m.only_isolated);
    // The higher of mark and oracle, on the 8-decimal wire.
    assert_eq!(m.mark_wire, U256::from(180_12000000u64));
    assert!(dex_market(&ctxs(), 3).unwrap().only_isolated);
    assert!(dex_market(&ctxs(), 9).is_err());
    let mut zero = ctxs();
    zero[1][2]["markPx"] = json!("0");
    assert!(dex_market(&zero, 2).is_err());
}

#[test]
fn a_hip3_position_comes_from_clearinghouse_state_in_lots() {
    let state = json!({"assetPositions":[
        {"type":"oneWay","position":{"coin":"xyz:NVDA","szi":"-1.25","leverage":{"type":"cross","value":5}}},
        {"type":"oneWay","position":{"coin":"xyz:TSLA","szi":"0.5","leverage":{"type":"isolated","value":3,"rawUsd":"-80.5"}}}
    ]});
    let p = dex_position(&state, "xyz:NVDA", 3).unwrap();
    assert_eq!((p.szi, p.leverage, p.isIsolated), (-1250, 5, false));
    let p = dex_position(&state, "xyz:TSLA", 3).unwrap();
    assert!(p.isIsolated);
    // No row is no position.
    let p = dex_position(&state, "xyz:GOLD", 4).unwrap();
    assert_eq!((p.szi, p.leverage), (0, 0));
    // Off the lot grid, or no list at all, refuses.
    assert!(dex_position(&state, "xyz:NVDA", 1).is_err());
    assert!(dex_position(&json!({}), "xyz:NVDA", 3).is_err());
    assert_eq!(size_lots("2", 2).unwrap(), 200);
}

#[test]
fn an_isolated_hip3_position_carries_its_posted_margin() {
    let state = |coin: &str, szi: &str, leverage: Value| {
        json!({"assetPositions":[
            {"type":"oneWay","position":{"coin":coin,"szi":szi,"leverage":leverage}}
        ]})
    };
    // A long pays for its size, so rawUsd is negative: posted margin minus
    // the notional bought.
    let long = state(
        "xyz:TSLA",
        "0.5",
        json!({"type":"isolated","value":3,"rawUsd":"-80.5"}),
    );
    let p = dex_position(&long, "xyz:TSLA", 3).unwrap();
    assert_eq!((p.szi, p.isIsolated), (500, true));
    assert_eq!(p.isolatedRawUsd, -80_500_000);
    // A short receives its notional, so rawUsd is positive.
    let short = state(
        "xyz:NVDA",
        "-1.25",
        json!({"type":"isolated","value":5,"rawUsd":"262.123456"}),
    );
    let p = dex_position(&short, "xyz:NVDA", 3).unwrap();
    assert_eq!((p.szi, p.isIsolated), (-1250, true));
    assert_eq!(p.isolatedRawUsd, 262_123_456);
    // Isolated without rawUsd, or with a malformed one, refuses rather
    // than counting zero margin.
    for leverage in [
        json!({"type":"isolated","value":5}),
        json!({"type":"isolated","value":5,"rawUsd":12}),
        json!({"type":"isolated","value":5,"rawUsd":"1.2345678"}),
        json!({"type":"isolated","value":5,"rawUsd":"abc"}),
    ] {
        let err = dex_position(&state("xyz:NVDA", "-1.25", leverage), "xyz:NVDA", 3);
        assert!(err.is_err());
    }
    // Cross ignores rawUsd.
    let cross = state(
        "xyz:NVDA",
        "-1.25",
        json!({"type":"cross","value":5,"rawUsd":"262.1"}),
    );
    assert_eq!(
        dex_position(&cross, "xyz:NVDA", 3).unwrap().isolatedRawUsd,
        0
    );
    assert_eq!(usd_raw("-0.000001").unwrap(), -1);
    assert_eq!(usd_raw("7").unwrap(), 7_000_000);
    assert!(usd_raw("-").is_err() && usd_raw("").is_err() && usd_raw("1.").is_ok());
}

fn amounts(value: i64, used: u64, ntl: u64) -> crate::reads::hypercore_margin::MarginAmounts {
    crate::reads::hypercore_margin::MarginAmounts {
        account_value: value,
        margin_used: used,
        gross_position_notional: ntl,
        raw_usd: 0,
    }
}

#[test]
fn combine_sums_every_dex_and_keeps_each_row() {
    let this = crate::policy::global_eval::DexLeverage {
        dex: 1,
        gross_after: U256::from(300u64),
        equity: 100,
    };
    let other = DexAccount {
        dex: 0,
        amounts: amounts(1_000, 50, 200),
        resting: U256::from(25u64),
        isolated: false,
    };
    let (gross, equity, rows) = combine(this, std::slice::from_ref(&other)).unwrap();
    assert_eq!((gross, equity), (U256::from(525u64), 1_100));
    assert_eq!(rows.iter().map(|r| r.dex).collect::<Vec<_>>(), vec![0, 1]);
    assert_eq!(rows[0].gross_after, U256::from(225u64));
    // Value limits: value and margin plus resting.
    assert_eq!(
        others_exposure(std::slice::from_ref(&other)).unwrap(),
        (U256::from(1_000u64), U256::from(75u64))
    );
    let mut negative = other.clone();
    negative.amounts.account_value = -1;
    assert_eq!(
        others_exposure(&[negative]).unwrap_err().gap,
        Gap::NegativeValue
    );
    // #158: an isolated position is counted with the same value and margin, not refused.
    let mut iso = other;
    iso.isolated = true;
    assert_eq!(
        others_exposure(&[iso]).unwrap(),
        (U256::from(1_000u64), U256::from(75u64))
    );
}

/// One stub Info endpoint answering per `type` and `dex`, recording each body.
async fn stub(
    seen: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
) -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new().route(
        "/info",
        post(move |Json(body): Json<Value>| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(body.clone());
                let dex = body["dex"].as_str().unwrap_or("");
                Json(match (body["type"].as_str().unwrap_or(""), dex) {
                    ("perpDexs", _) => json!([null, {"name":"xyz"}]),
                    ("metaAndAssetCtxs", "xyz") => ctxs(),
                    ("clearinghouseState", "xyz") => json!({"assetPositions":[
                        {"type":"oneWay","position":{"coin":"xyz:NVDA","szi":"2","leverage":{"type":"cross","value":4}}}
                    ]}),
                    ("clearinghouseState", "") => json!({"assetPositions":[]}),
                    ("frontendOpenOrders", "xyz") => json!([
                        {"coin":"xyz:NVDA","children":[],"isTrigger":false,"limitPx":"170","sz":"1","side":"B"}
                    ]),
                    ("frontendOpenOrders", _) => json!([]),
                    _ => json!({"error":"unexpected"}),
                })
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/info", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, server)
}

fn now() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp()).unwrap()
}

#[tokio::test]
async fn every_info_read_names_its_dex() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (endpoint, server) = stub(seen.clone()).await;
    let safe = Address::repeat_byte(5);
    let (names, count) = dex_names(&endpoint, now(), &[0, 1].into()).await.unwrap();
    assert_eq!(names, vec![(0, String::new()), (1, "xyz".into())]);
    assert_eq!(count, 2);
    let (orders, _) = open_orders_in(safe, &endpoint, "xyz").await.unwrap();
    assert_eq!(orders[0]["coin"], "xyz:NVDA");
    assert_eq!(
        resting_notional(&orders).unwrap(),
        U256::from(170_000_000u64)
    );
    let view = isolated_in(safe, &endpoint, "xyz:NVDA", "xyz")
        .await
        .unwrap();
    assert!(view.lists_market && !view.isolated);
    let p = position_now(safe, &endpoint, now(), 1, 110_002)
        .await
        .unwrap();
    assert_eq!(p.szi, 2_000);
    // A stale block refuses the names, and the best-effort position is None.
    assert!(
        dex_names(&endpoint, now() - 600, &[0, 1].into())
            .await
            .is_err()
    );
    assert!(
        position_now(safe, &endpoint, now() - 600, 1, 110_002)
            .await
            .is_none()
    );
    let bodies = seen.lock().unwrap().clone();
    for kind in [
        "frontendOpenOrders",
        "clearinghouseState",
        "metaAndAssetCtxs",
    ] {
        assert!(
            bodies
                .iter()
                .any(|b| b["type"] == kind && b["dex"] == "xyz"),
            "{kind} read with dex xyz"
        );
    }
    server.abort();
}
