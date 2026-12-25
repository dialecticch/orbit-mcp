//! The bounded HYPE spot buy is a buy-only IOC on HYPE/USDC, from a composed `hyperliquid-spot-buy`
//! position of a perps template package; the agent chooses size and highest price within the spot
//! grid, the curator's signed price allowance and Hyperliquid's minimum order value. Pure checks.
use super::*;

fn position(key: &str, id: &str, source: &str) -> crate::compose::CaliberPosition {
    crate::compose::CaliberPosition {
        position_id: id.into(),
        group_id: "0".into(),
        description: "HYPE gas for withdraws".into(),
        instruction_key: key.into(),
        vars: [
            ("label", "HYPE gas for withdraws"),
            ("asset", "10107"),
            ("sz_scale_factor", "1000000"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect(),
        position_tokens: vec![],
        tags: vec![],
        source: source.into(),
        also_from: vec![],
    }
}

fn composed() -> Vec<crate::compose::CaliberPosition> {
    vec![
        position(
            crate::perp_markets::SPOT_BUY_KEY,
            "1105",
            crate::perp_markets::SOURCE,
        ),
        position(
            crate::perp_markets::SPOT_SALE_KEY,
            "1104",
            crate::perp_markets::SOURCE,
        ),
        position("hyperliquid-perp", "1103", crate::perp_markets::SOURCE),
        position(
            crate::perp_markets::SPOT_BUY_KEY,
            "77",
            "package:someone/else",
        ),
    ]
}

/// 0.50 HYPE at no more than 25 USDC (12.5 USDC), as the leaf encodes it.
fn buy() -> CoreLimitOrder {
    CoreLimitOrder {
        asset: 10107,
        isBuy: true,
        limitPx: 2_500_000_000,
        sz: 50_000_000,
        reduceOnly: false,
        tif: 3,
        // The one id the reviewed instruction gives every purchase of this pair (its slot is fixed).
        cloid: 0x0000_0000_0000_0043_4c4f_4944_0002_77b0,
    }
}

fn wire(o: &CoreLimitOrder) -> Vec<u8> {
    let mut bytes = vec![1, 0, 0, 1];
    bytes.extend(o.abi_encode());
    bytes
}

#[test]
fn a_buy_ioc_on_the_reviewed_position_is_accepted_at_any_size_on_the_grid() {
    let order = spot_buy_order(&wire(&buy()), "1105", &composed()).unwrap();
    assert_eq!(order.asset, 10107);
    // Mid 24 USDC, a 5% signed allowance: 25 is within 25.2.
    let notional = spot_buy_bounds(&order, 2, 2_400_000_000, Some(500)).unwrap();
    assert_eq!(notional, U256::from(12_500_000u64), "12.5 USDC, 6 decimals");
    // The agent chooses the size: 0.21 HYPE at 48 passes too.
    let mut small = buy();
    small.sz = 21_000_000;
    small.limitPx = 4_800_000_000;
    let order = spot_buy_order(&wire(&small), "1105", &composed()).unwrap();
    assert!(spot_buy_bounds(&order, 2, 4_800_000_000, Some(500)).is_ok());
}

#[test]
fn a_sell_a_resting_order_or_a_reduce_only_order_is_refused() {
    let cases: [fn(&mut CoreLimitOrder); 6] = [
        |o| o.isBuy = false,
        |o| o.tif = 1, // GTC
        |o| o.tif = 2, // ALO
        |o| o.reduceOnly = true,
        |o| o.sz = 0,
        |o| o.limitPx = 0,
    ];
    for (i, change) in cases.into_iter().enumerate() {
        let mut o = buy();
        change(&mut o);
        assert!(
            spot_buy_order(&wire(&o), "1105", &composed()).is_err(),
            "case {i}"
        );
    }
}

#[test]
fn only_the_reviewed_buy_position_and_its_own_asset_reach_the_spot_market() {
    let mut other = buy();
    other.asset = 10150;
    assert!(spot_buy_order(&wire(&other), "1105", &composed()).is_err());
    let mut perp = buy();
    perp.asset = 159;
    assert!(spot_buy_order(&wire(&perp), "1105", &composed()).is_err());
    // The sale, a perp position, another package's look-alike, an unknown id.
    for id in ["1104", "1103", "77", "9999"] {
        assert!(
            spot_buy_order(&wire(&buy()), id, &composed()).is_err(),
            "position {id}"
        );
    }
    // A cancel payload is not an order; the sale never accepts the buy.
    let mut cancel = wire(&buy());
    cancel[3] = 11;
    assert!(spot_buy_order(&cancel, "1105", &composed()).is_err());
    assert!(spot_sale_order(&wire(&buy()), "1104", &composed()).is_err());
    // Every other order path keeps refusing a spot asset.
    assert!(super::order(&wire(&buy())).is_err());
}

#[test]
fn a_buy_position_outside_the_reviewed_pair_is_refused() {
    for (k, v) in [("asset", "10150"), ("sz_scale_factor", "100000")] {
        let mut c = composed();
        c[0].vars.insert(k.into(), v.into());
        let mut o = buy();
        if k == "asset" {
            o.asset = 10150;
        }
        assert!(spot_buy_order(&wire(&o), "1105", &c).is_err(), "{k}={v}");
    }
}

#[test]
fn an_off_grid_size_or_price_or_an_over_precise_price_is_refused() {
    // HYPE szDecimals 2: size in 0.01 lots, price with at most 6 decimals.
    let mut off_price = buy();
    off_price.limitPx = 2_500_000_050;
    assert!(spot_buy_bounds(&off_price, 2, 2_500_000_000, Some(500)).is_err());
    let mut off_size = buy();
    off_size.sz = 50_000_001;
    assert!(spot_buy_bounds(&off_size, 2, 2_500_000_000, Some(500)).is_err());
    // Five significant figures (25.1234 has six): refused before it is sent.
    let mut precise = buy();
    precise.limitPx = 2_512_340_000;
    let Err(e) = spot_buy_order(&wire(&precise), "1105", &composed()) else {
        panic!("accepted");
    };
    assert!(e.to_string().contains("as precise as"), "{e}");
}

#[test]
fn a_price_above_the_signed_allowance_or_without_one_is_refused() {
    let order = buy();
    // Mid 23: 23 x 1.05 = 24.15 < 25.
    let Err(e) = spot_buy_bounds(&order, 2, 2_300_000_000, Some(500)) else {
        panic!("accepted");
    };
    assert!(e.to_string().contains("allowance"), "{e}");
    assert!(
        e.to_string()
            .contains("highest price allowed right now is 24.15 USDC"),
        "{e}"
    );
    // Exactly at the bound passes: mid 25, any allowance.
    assert!(spot_buy_bounds(&order, 2, 2_500_000_000, Some(1)).is_ok());
    // No signed allowance: Orbit has no number of its own, so it refuses.
    assert!(spot_buy_bounds(&order, 2, 2_500_000_000, None).is_err());
    // A zero mid is unreadable, never "anything goes".
    assert!(spot_buy_bounds(&order, 2, 0, Some(500)).is_err());
}

/// The highest price a refusal names passes when it is given, and the next one up doesn't.
#[test]
fn the_highest_price_named_is_one_hyperliquid_takes() {
    for (mid, bps) in [
        (2_345_670_000u64, 500u32),
        (2_300_000_000, 37),
        (99_990_000, 500),
        (12_345_600_000_000, 11),
        (1_234_500_000_000, 333),
    ] {
        let mut o = buy();
        o.sz = 100_000_000_000;
        let bound = mid / 10_000 * u64::from(10_000 + bps);
        o.limitPx = highest_on_grid(bound, 2);
        assert!(within_significant_figures(o.limitPx), "{mid}");
        assert!(spot_buy_bounds(&o, 2, mid, Some(bps)).is_ok(), "{mid}");
        assert!(bound - o.limitPx < (bound / 10_000).max(100), "{mid}");
        o.limitPx = highest_on_grid(bound * 2, 2);
        let e = spot_buy_bounds(&o, 2, mid, Some(bps)).unwrap_err();
        let named = crate::pipeline::core_transfer::units_8(highest_on_grid(bound, 2));
        assert!(
            e.to_string()
                .contains(&format!("allowed right now is {named} USDC")),
            "{e}"
        );
    }
}

#[test]
fn an_order_below_hyperliquids_minimum_order_value_is_refused_with_the_size_it_needs() {
    // Hyperliquid's documented 10 USDC (MinTradeSpotNtl), cited, not chosen.
    assert_eq!(SPOT_MIN_ORDER_VALUE_8DP, 1_000_000_000);
    let mut o = buy();
    o.limitPx = 1_900_000_000; // 0.5 x 19 = 9.5 USDC
    let Err(e) = spot_buy_bounds(&o, 2, 1_900_000_000, Some(500)) else {
        panic!("accepted");
    };
    let e = e.to_string();
    assert!(e.contains("9.5") && e.contains("10 USDC"), "{e}");
    // 10 / 19 = 0.5263…, up to the 0.01 lot: 0.53 HYPE.
    assert!(e.contains("at least 0.53 HYPE"), "{e}");
    // At the minimum it passes.
    o.limitPx = 2_000_000_000;
    assert!(spot_buy_bounds(&o, 2, 2_000_000_000, Some(500)).is_ok());
}

/// The Safe's Core spot is counted for the order being judged, from the same spot read as the
/// preflight. 6-decimal USD.
fn spot(usdc: &str, hype: &str, at_ms: u64) -> Option<(String, String, u64)> {
    Some((usdc.into(), hype.into(), at_ms))
}

#[test]
fn a_spot_buy_counts_core_spot_and_its_hype_after_the_order() {
    // 44 USDC and 0.1 HYPE on spot, HYPE at 24 (mid), buying 0.5 at <= 25,
    // with 3 USDC of perp margin in use.
    let (value, position, account) = spot_buy_exposure(
        spot("44.0", "0.1", 1_000_000).as_ref(),
        Some("0"),
        1_000,
        &buy(),
        (2_400_000_000, 2_400_000_000),
        3_000_000,
    )
    .unwrap();
    assert_eq!(value, U256::from(46_400_000u64), "44 + 0.1 x 24");
    // (0.1 + 0.5) x max(24, 25) = 15.
    assert_eq!(position, U256::from(15_000_000u64));
    assert_eq!(
        account,
        U256::from(18_000_000u64),
        "plus the perp margin in use"
    );
}

#[test]
fn an_unreadable_or_stale_core_spot_read_is_unknown_never_zero() {
    for read in [
        None,
        spot("unavailable", "0", 1_000_000),
        spot("44.0", "", 1_000_000),
        // Read more than a minute away from the pinned block.
        spot("44.0", "0.1", 1_061_000),
    ] {
        let Err(gap) = spot_buy_exposure(
            read.as_ref(),
            Some("0"),
            1_000,
            &buy(),
            (2_400_000_000, 2_400_000_000),
            0,
        ) else {
            panic!("{read:?} accepted");
        };
        assert_eq!(gap.gap, Gap::Unreadable, "{read:?}");
        assert_eq!(gap.gap.code(), "unreadable");
    }
    // Counted into the Safe, an unreadable read leaves the total unknown, so
    // a cap that divides by it refuses with the unreadable reason.
    let gap = spot_buy_exposure(
        None,
        Some("0"),
        1_000,
        &buy(),
        (2_400_000_000, 2_400_000_000),
        0,
    )
    .unwrap_err();
    let counted = count_into_safe(
        Some(Err(gap)),
        || Ok::<_, ()>(vec![]),
        Some(1),
        Some(crate::portfolio::Signed::credit(U256::from(1u8))),
        None,
    );
    assert_eq!(counted.nav, None);
    assert_eq!(counted.reason, Some(NAV_REASON));
}

/// A3: HYPE on its way from HyperEVM to Core is held for the cap: it raises the position and the
/// account, never the total; an escrow Orbit cannot read refuses.
#[test]
fn hype_on_its_way_to_core_counts_toward_the_cap_not_the_total() {
    let read = spot("44.0", "0.1", 1_000_000);
    let (value, position, account) = spot_buy_exposure(
        read.as_ref(),
        Some("0.4"),
        1_000,
        &buy(),
        (2_400_000_000, 2_400_000_000),
        3_000_000,
    )
    .unwrap();
    assert_eq!(value, U256::from(46_400_000u64), "the total is unchanged");
    // (0.1 + 0.4 in transit + 0.5) x 25 = 25.
    assert_eq!(position, U256::from(25_000_000u64));
    assert_eq!(account, U256::from(28_000_000u64));
    let gap = spot_buy_exposure(
        read.as_ref(),
        None,
        1_000,
        &buy(),
        (2_400_000_000, 2_400_000_000),
        0,
    )
    .unwrap_err();
    assert_eq!(gap.gap, Gap::Unreadable);

    use crate::reads::hypercore::escrowed_hype_in_transit as escrow;
    assert_eq!(
        escrow(&serde_json::json!({"balances": []})).as_deref(),
        Some("0")
    );
    assert_eq!(
        escrow(
            &serde_json::json!({"evmEscrows": [{"coin": "HYPE", "token": 150, "total": "0.4"}]})
        )
        .as_deref(),
        Some("0.4")
    );
    assert_eq!(
        escrow(&serde_json::json!({"evmEscrows": [{"coin": "USDC", "token": 0, "total": "3"}]}))
            .as_deref(),
        Some("0")
    );
    assert_eq!(
        escrow(&serde_json::json!({"evmEscrows": [{"coin": "HYPE", "token": 150, "total": "-1"}]})),
        None
    );
    assert_eq!(escrow(&serde_json::json!({"evmEscrows": "x"})), None);
}

/// Two connections, two spot prices: the order must fit both, the value takes the lower one and the
/// position the higher one.
#[test]
fn a_spot_buy_is_judged_by_the_stricter_of_two_prices() {
    let mut order = buy();
    order.limitPx = 2_500_000_000;
    let at = |low, high| spot_buy_bounds_at_both(&order, 2, (low, high), Some(100));
    // 1 % allowed: 25 fits 24.8 and 24.9.
    assert!(at(2_480_000_000, 2_490_000_000).is_ok());
    // 25 fits 24.9 but not 24.0: refused as a price that moved, with the way on.
    let e = at(2_400_000_000, 2_490_000_000).unwrap_err().to_string();
    assert!(e.contains("price moved") && e.contains("Try again"), "{e}");
    // It fits neither: the ordinary refusal.
    let e = at(2_300_000_000, 2_400_000_000).unwrap_err().to_string();
    assert!(e.contains("above the package's price allowance"), "{e}");
    // 1 % above the lower price, 23, so that it fits both.
    assert!(e.contains("allowed right now is 23.23 USDC"), "{e}");
    let count = |mids| {
        spot_buy_exposure(
            spot("44.0", "0.1", 1_000_000).as_ref(),
            Some("0"),
            1_000,
            &order,
            mids,
            0,
        )
        .unwrap()
    };
    let (value, position, _) = count((2_400_000_000, 2_600_000_000));
    assert_eq!(value, U256::from(46_400_000u64), "44 + 0.1 x 24");
    assert_eq!(position, U256::from(15_600_000u64), "0.6 x 26");
}

/// The record knows a spot order; the check before a send still takes perps only.
#[test]
fn a_spot_order_is_read_for_the_record_and_still_refused_as_a_perp_order() {
    let mut sale = buy();
    sale.isBuy = false;
    for o in [buy(), sale] {
        assert!(order(&wire(&o)).is_err(), "not a perp order");
        let read = order_for_record(&wire(&o)).expect("recorded");
        assert_eq!(read.abi_encode(), o.abi_encode());
    }
    // A perp order is recorded exactly as the check reads it.
    let mut perp = buy();
    perp.asset = 3;
    assert_eq!(
        order_for_record(&wire(&perp)).unwrap().abi_encode(),
        order(&wire(&perp)).unwrap().abi_encode()
    );
}

/// Anything that isn't exactly the order the instructions send gets no order in the record.
#[test]
fn a_payload_that_is_not_a_whole_spot_order_is_not_recorded() {
    let with = |change: fn(&mut CoreLimitOrder)| {
        let mut o = buy();
        change(&mut o);
        order_for_record(&wire(&o))
    };
    assert!(with(|o| o.cloid = 0).is_none(), "no client id");
    assert!(with(|o| o.sz = 0).is_none(), "no size");
    assert!(with(|o| o.limitPx = 0).is_none(), "no price");
    assert!(with(|o| o.reduceOnly = true).is_none(), "reduce-only");
    assert!(with(|o| o.tif = 2).is_none(), "a resting order");
    assert!(
        with(|o| o.asset = 100_000).is_none(),
        "neither perp nor spot"
    );
    let whole = wire(&buy());
    assert!(order_for_record(&whole[..whole.len() - 1]).is_none());
    let mut longer = whole.clone();
    longer.push(0);
    assert!(order_for_record(&longer).is_none());
    let mut other_action = whole;
    other_action[3] = 2;
    assert!(order_for_record(&other_action).is_none());
}

/// Every purchase has the same client id. One Hyperliquid rejected is reported so, for good; a
/// later one's fill is never shown as an earlier one's.
#[test]
fn a_spot_order_is_judged_only_by_its_own_result() {
    let id = format!("{:#034x}", buy().cloid);
    let sent = json!({"order": {"cloid": id, "asset": 10107, "is_buy": true,
        "sz_wire": "50000000", "limit_px_wire": "2500000000"}});
    let answer = |state: &str, left: &str, coin: &str, at_ms: u64| {
        json!({"status": "order", "order": {"status": state, "order": {"oid": 7, "cloid": id,
            "coin": coin, "side": "B", "limitPx": "25.0", "origSz": "0.5", "sz": left,
            "timestamp": at_ms}}})
    };
    let rejected = answer("iocCancelRejected", "0.5", "@107", 1_002_000);
    let out = order_outcome(&sent, Some(&rejected), Some(&json!([])), 1_000);
    assert_eq!(out["state"], "no_fill");
    let own = answer("filled", "0.0", "@107", 1_002_000);
    assert_eq!(
        order_outcome(&sent, Some(&own), None, 1_000)["state"],
        "filled"
    );
    let later = answer("filled", "0.0", "@107", 9_000_000);
    let another_pair = answer("filled", "0.0", "@1", 1_002_000);
    for other in [later, another_pair] {
        let out = order_outcome(&sent, Some(&other), None, 1_000);
        assert_eq!(out["state"], "unresolvable");
        assert_eq!(out["status_line"], ANOTHER_ORDER_LINE);
    }
}
