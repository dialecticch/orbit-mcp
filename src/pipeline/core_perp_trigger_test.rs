//! Trigger orders in the perp-cap numerator, replayed from a real `openOrders` capture
//! (`tests/fixtures/real/hyperliquid/openOrders.json`). The matching `frontendOpenOrders` capture
//! marks the first row as an untriggered `Stop Market` trigger (`isTrigger: true`, trigger 81346).
use super::*;

const OPEN_ORDERS: &str = r#"[
    {"coin": "BTC", "side": "A", "limitPx": "73211.0", "sz": "0.0", "oid": 572695006379,
     "timestamp": 1791860317234, "origSz": "0.0", "reduceOnly": true},
    {"coin": "ETH", "side": "B", "limitPx": "2324.2", "sz": "1.8189", "oid": 567804308564,
     "timestamp": 1791386155678, "origSz": "1.8189"},
    {"coin": "@591", "side": "A", "limitPx": "0.0000578", "sz": "11131389.6999999993",
     "oid": 469013197699, "timestamp": 1781462122817, "origSz": "11131389.6999999993"}
]"#;

fn order() -> CoreLimitOrder {
    CoreLimitOrder {
        asset: 1,
        isBuy: true,
        limitPx: 2_000 * 100_000_000,
        sz: 100_000_000,
        reduceOnly: false,
        tif: 2,
        cloid: 0,
    }
}

fn usd(v: u64) -> U256 {
    U256::from(v) * U256::from(1_000_000u64)
}

/// `openOrders` lists an untriggered trigger order but without its trigger price or flag, so the
/// numerator reads `frontendOpenOrders`; an `openOrders`-shaped row fails closed instead of being
/// counted at its limit price.
#[test]
fn open_orders_lists_triggers_but_cannot_price_them_so_the_read_is_frontend() {
    let open: Value = serde_json::from_str(OPEN_ORDERS).unwrap();
    let frontend: Value = serde_json::from_str(FRONTEND).unwrap();
    assert_eq!(open[0]["oid"], frontend[0]["oid"], "the same trigger row");
    assert!(open[0].get("triggerPx").is_none() && frontend[0]["isTrigger"] == true);
    let mark = U256::from(2_000u64 * 100_000_000);
    let perps = Value::Array(open.as_array().unwrap()[..2].to_vec());
    assert!(leverage_numerator(U256::ZERO, &perps, &order(), mark).is_err());
    // The frontend shape: the reduce-only trigger is excluded; ETH 1.8189 at
    // 2324.2 = 4227.49 (rounded up) plus this order, 1 at 2000.
    let n = leverage_numerator(U256::ZERO, &frontend, &order(), mark).unwrap();
    assert_eq!(n, U256::from(4_227_487_380u64) + usd(2_000));
}

/// Spot orders open no perp exposure and are left out of every perp numerator. They are told apart
/// by the exchange's spot marker in the coin: `@<index>` or a `BASE/QUOTE` pair. A coin that is
/// neither a spot marker nor a perp name refuses (fail closed).
#[test]
fn spot_orders_are_left_out_and_an_unclassifiable_coin_refuses() {
    let rows: Value = serde_json::from_str(FRONTEND).unwrap();
    let mark = U256::from(2_000u64 * 100_000_000);
    let base = leverage_numerator(U256::ZERO, &rows, &order(), mark).unwrap();
    let with = |coin: &str| {
        let mut rows = rows.clone();
        rows.as_array_mut()
            .unwrap()
            .push(json!({"coin": coin, "side": "A",
            "limitPx": "0.0000578", "sz": "11131389.6999999993", "children": [], "isTrigger": false,
            "triggerPx": "0.0", "isPositionTpsl": false, "reduceOnly": false}));
        rows
    };
    for spot in ["@591", "PURR/USDC"] {
        assert_eq!(
            leverage_numerator(U256::ZERO, &with(spot), &order(), mark).unwrap(),
            base,
            "{spot}"
        );
        let (_, other) = market_split(
            &PerpAssetInfo {
                coin: "SOL".into(),
                marginTableId: 0,
                szDecimals: 2,
                maxLeverage: 20,
                onlyIsolated: false,
            },
            &Position {
                szi: 0,
                entryNtl: 0,
                isolatedRawUsd: 0,
                leverage: 5,
                isIsolated: false,
            },
            &with(spot),
            mark,
        )
        .unwrap();
        assert_eq!(other, U256::from(4_227_487_380u64), "{spot}");
        assert_eq!(
            resting_notional(&with(spot)).unwrap(),
            U256::from(4_227_487_380u64)
        );
    }
    // A builder-deployed perp market ("dex:NAME") is a perp and counts.
    let mut builder = with("xyz:TSLA");
    builder[2]["sz"] = json!("1");
    builder[2]["limitPx"] = json!("100");
    assert_eq!(
        leverage_numerator(U256::ZERO, &builder, &order(), mark).unwrap(),
        base + usd(100)
    );
    for odd in ["", "@", "@5x", "PURR/", "BTC USD", "a:b:c", "/USDC"] {
        assert!(
            leverage_numerator(U256::ZERO, &with(odd), &order(), mark).is_err(),
            "{odd:?} must refuse"
        );
        assert!(resting_notional(&with(odd)).is_err(), "{odd:?}");
    }
}

/// A real `frontendOpenOrders` capture, first two rows, verbatim.
const FRONTEND: &str = r#"[
    {"coin": "BTC", "side": "A", "limitPx": "73211.0", "sz": "0.0", "oid": 572695006379,
     "timestamp": 1791860317234, "triggerCondition": "Price below 81346", "isTrigger": true,
     "triggerPx": "81346.0", "children": [], "isPositionTpsl": true, "reduceOnly": true,
     "orderType": "Stop Market", "origSz": "0.0", "tif": null, "cloid": null},
    {"coin": "ETH", "side": "B", "limitPx": "2324.2", "sz": "1.8189", "oid": 567804308564,
     "timestamp": 1791386155678, "triggerCondition": "N/A", "isTrigger": false,
     "triggerPx": "0.0", "children": [], "isPositionTpsl": false, "reduceOnly": false,
     "orderType": "Limit", "origSz": "1.8189", "tif": "Gtc", "cloid": null}
]"#;

/// A stop that SELLS triggers above its limit price, so counting it at the limit undercounts what
/// it can open. A trigger that is not reduce-only counts at the higher of its trigger and limit
/// prices, in every numerator.
#[test]
fn a_non_reduce_only_trigger_counts_at_the_higher_of_trigger_and_limit() {
    let mut rows: Value = serde_json::from_str(FRONTEND).unwrap();
    let mark = U256::from(2_000u64 * 100_000_000);
    let base = leverage_numerator(U256::ZERO, &rows, &order(), mark).unwrap();
    rows[0]["reduceOnly"] = json!(false);
    rows[0]["isPositionTpsl"] = json!(false);
    rows[0]["sz"] = json!("0.01");
    let with = leverage_numerator(U256::ZERO, &rows, &order(), mark).unwrap();
    assert_eq!(
        with - base,
        usd(81_346) / U256::from(100u64),
        "at the trigger, not 732.11"
    );

    // The same rule for this market's own exposure and the other markets'.
    let btc = PerpAssetInfo {
        coin: "BTC".into(),
        marginTableId: 0,
        szDecimals: 5,
        maxLeverage: 40,
        onlyIsolated: false,
    };
    let flat = Position {
        szi: 0,
        entryNtl: 0,
        isolatedRawUsd: 0,
        leverage: 10,
        isIsolated: false,
    };
    let cheap_mark = U256::from(1u64);
    let (_, other) = market_split(
        &PerpAssetInfo {
            coin: "SOL".into(),
            ..btc.clone()
        },
        &flat,
        &rows,
        cheap_mark,
    )
    .unwrap();
    assert_eq!(
        other,
        usd(81_346) / U256::from(100u64) + U256::from(4_227_487_380u64)
    );
    let mut btc_order = order();
    btc_order.asset = 0;
    btc_order.sz = 0;
    let gross = gross_after(&btc_order, &btc, &flat, &rows, cheap_mark);
    assert_eq!(gross.unwrap(), usd(81_346) / U256::from(100u64));
}

/// Anything about a trigger that cannot be established fails closed: a
/// missing or malformed trigger flag, a trigger with no trigger price, and a
/// whole-position stop (size 0 means "the position") that is not reduce-only.
#[test]
fn an_unknown_trigger_fails_closed() {
    let mark = U256::from(2_000u64 * 100_000_000);
    let base: Value = serde_json::from_str(FRONTEND).unwrap();
    let mutate = |f: &dyn Fn(&mut Value)| {
        let mut rows = base.clone();
        rows[0]["reduceOnly"] = json!(false);
        rows[0]["isPositionTpsl"] = json!(false);
        rows[0]["sz"] = json!("0.01");
        f(&mut rows[0]);
        leverage_numerator(U256::ZERO, &rows, &order(), mark)
    };
    assert!(
        mutate(&|r| {
            r.as_object_mut().unwrap().remove("isTrigger");
        })
        .is_err()
    );
    assert!(mutate(&|r| r["isTrigger"] = json!("true")).is_err());
    assert!(
        mutate(&|r| {
            r.as_object_mut().unwrap().remove("triggerPx");
        })
        .is_err()
    );
    assert!(
        mutate(&|r| {
            r["isPositionTpsl"] = json!(true);
            r["sz"] = json!("0.0");
        })
        .is_err()
    );
    // Reduce-only rows are excluded whatever they carry.
    assert!(leverage_numerator(U256::ZERO, &base, &order(), mark).is_ok());
}

/// A flip (an order that crosses the position) counts the order in full and
/// never nets the position it closes: both sides are in the numerator.
#[test]
fn a_flip_counts_the_new_side_in_full() {
    let mark = U256::from(2_000u64 * 100_000_000);
    let eth = PerpAssetInfo {
        coin: "ETH".into(),
        marginTableId: 0,
        szDecimals: 4,
        maxLeverage: 25,
        onlyIsolated: false,
    };
    // Long 1 ETH; sell 3 at 2000 (closes 1, opens 2 short).
    let long = Position {
        szi: 10_000,
        entryNtl: 0,
        isolatedRawUsd: 0,
        leverage: 5,
        isIsolated: false,
    };
    let mut sell = order();
    sell.isBuy = false;
    sell.sz = 300_000_000;
    let gross = gross_after(&sell, &eth, &long, &json!([]), mark).unwrap();
    assert_eq!(gross, usd(2_000) + usd(6_000), "position + the whole order");
    let n = leverage_numerator(usd(2_000), &json!([]), &sell, mark).unwrap();
    assert_eq!(n, usd(8_000));
}

/// `frontendOpenOrders` rows carry `children` (a TP/SL grouped with a parent order). The increase
/// is refused unless every child is `reduceOnly: true`; a missing or unreadable `children` field
/// refuses too. In every numerator.
#[test]
fn an_order_whose_children_are_not_all_reduce_only_refuses() {
    let rows: Value = serde_json::from_str(FRONTEND).unwrap();
    let mark = U256::from(2_000u64 * 100_000_000);
    let base = leverage_numerator(U256::ZERO, &rows, &order(), mark).unwrap();
    let with = |children: Option<Value>| {
        let mut rows = rows.clone();
        match children {
            Some(c) => rows[1]["children"] = c,
            None => {
                rows[1].as_object_mut().unwrap().remove("children");
            }
        }
        rows
    };
    let stop = |reduce: Value| {
        json!([{"coin":"ETH","side":"A","limitPx":"2000","sz":"2",
        "children":[], "isTrigger":true,"triggerPx":"2100","isPositionTpsl":false,"reduceOnly":reduce,
        "orderType":"Stop Market","children":[]}])
    };
    // Every child reduce-only: the parent counts as before.
    let ok = with(Some(stop(json!(true))));
    assert_eq!(
        leverage_numerator(U256::ZERO, &ok, &order(), mark).unwrap(),
        base
    );
    assert!(resting_notional(&ok).is_ok());
    let eth = PerpAssetInfo {
        coin: "ETH".into(),
        marginTableId: 0,
        szDecimals: 4,
        maxLeverage: 25,
        onlyIsolated: false,
    };
    let sol = PerpAssetInfo {
        coin: "SOL".into(),
        ..eth.clone()
    };
    let flat = Position {
        szi: 0,
        entryNtl: 0,
        isolatedRawUsd: 0,
        leverage: 5,
        isIsolated: false,
    };
    let mut eth_order = order();
    eth_order.asset = 1;
    for bad in [
        with(Some(stop(json!(false)))),
        with(Some(stop(Value::Null))),
        with(Some(json!([{"coin":"ETH"}]))),
        with(Some(json!("[]"))),
        with(Some(Value::Null)),
        with(None),
    ] {
        assert!(
            leverage_numerator(U256::ZERO, &bad, &order(), mark).is_err(),
            "{bad}"
        );
        assert!(resting_notional(&bad).is_err(), "{bad}");
        assert!(market_split(&sol, &flat, &bad, mark).is_err(), "{bad}");
        assert!(
            gross_after(&eth_order, &eth, &flat, &bad, mark).is_err(),
            "{bad}"
        );
    }
    // A reduce-only parent whose child is not reduce-only refuses as well:
    // the child can still open once the parent fills.
    let mut parent = with(Some(stop(json!(false))));
    parent[1]["reduceOnly"] = json!(true);
    assert!(leverage_numerator(U256::ZERO, &parent, &order(), mark).is_err());
}
