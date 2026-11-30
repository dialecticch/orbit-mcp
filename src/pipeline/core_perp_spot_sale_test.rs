//! The sell-only spot sale is the one path to a spot market (asset 10000 + pair index), and only
//! for a composed `hyperliquid-spot-sale` position from a perps template package. Pure checks.
use super::*;

fn position(key: &str, id: &str, asset: &str, source: &str) -> crate::compose::CaliberPosition {
    crate::compose::CaliberPosition {
        position_id: id.into(),
        group_id: "0".into(),
        description: "HYPE/USDC spot sale".into(),
        instruction_key: key.into(),
        vars: [
            ("label".to_string(), "HYPE/USDC spot sale".to_string()),
            ("asset".to_string(), asset.to_string()),
            ("sz_scale_factor".to_string(), "1000000".to_string()),
        ]
        .into_iter()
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
            crate::perp_markets::SPOT_SALE_KEY,
            "1104",
            "10107",
            crate::perp_markets::SOURCE,
        ),
        position(
            "hyperliquid-perp",
            "1103",
            "10107",
            crate::perp_markets::SOURCE,
        ),
        position(
            crate::perp_markets::SPOT_SALE_KEY,
            "77",
            "10107",
            "package:someone/else",
        ),
    ]
}

/// 1.5 HYPE at no less than 20 USDC, as the leaf encodes it.
fn sale() -> CoreLimitOrder {
    CoreLimitOrder {
        asset: 10107,
        isBuy: false,
        limitPx: 20_000_000 * 100,
        sz: 150 * 1_000_000,
        reduceOnly: false,
        tif: 3,
        cloid: (0x434c4f4944u128 << 32) | (10107u128 << 4),
    }
}

fn wire(o: &CoreLimitOrder) -> Vec<u8> {
    let mut bytes = vec![1, 0, 0, 1];
    bytes.extend(o.abi_encode());
    bytes
}

#[test]
fn a_sell_ioc_on_the_reviewed_spot_sale_position_is_accepted() {
    let order = spot_sale_order(&wire(&sale()), "1104", &composed()).unwrap();
    assert_eq!(order.asset, 10107);
    assert_eq!(spot_index(order.asset), Some(107));
    assert!(!off_spot_grid(order.sz, order.limitPx, 2));
}

#[test]
fn a_buy_a_resting_order_or_a_reduce_only_order_is_refused() {
    let cases: [fn(&mut CoreLimitOrder); 5] = [
        |o| o.isBuy = true,
        |o| o.tif = 1,
        |o| o.tif = 2,
        |o| o.reduceOnly = true,
        |o| o.sz = 0,
    ];
    for (i, change) in cases.into_iter().enumerate() {
        let mut o = sale();
        change(&mut o);
        assert!(
            spot_sale_order(&wire(&o), "1104", &composed()).is_err(),
            "case {i}"
        );
    }
}

#[test]
fn only_the_reviewed_spot_sale_position_and_its_own_asset_reach_a_spot_market() {
    // The order's asset must be the position's.
    let mut other = sale();
    other.asset = 10150;
    assert!(spot_sale_order(&wire(&other), "1104", &composed()).is_err());
    // A perp asset is not a spot sale.
    let mut perp = sale();
    perp.asset = 159;
    assert!(spot_sale_order(&wire(&perp), "1104", &composed()).is_err());
    // A perp position, another package's look-alike, or an unknown one.
    for id in ["1103", "77", "9999"] {
        assert!(
            spot_sale_order(&wire(&sale()), id, &composed()).is_err(),
            "position {id}"
        );
    }
    // A cancel or any other action payload is not an order.
    let mut cancel = wire(&sale());
    cancel[3] = 11;
    assert!(spot_sale_order(&cancel, "1104", &composed()).is_err());
}

/// Every other path keeps refusing a spot asset.
#[test]
fn every_other_order_path_still_refuses_a_spot_asset() {
    for o in [sale(), {
        let mut b = sale();
        b.isBuy = true;
        b.tif = 2;
        b
    }] {
        assert!(super::order(&wire(&o)).is_err());
    }
}

#[test]
fn the_spot_grid_is_eight_minus_size_decimals() {
    // HYPE: szDecimals 2 → size in 0.01 lots, price with at most 6 decimals.
    assert!(!off_spot_grid(150_000_000, 2_012_345_600, 2));
    assert!(off_spot_grid(150_000_001, 2_000_000_000, 2));
    assert!(off_spot_grid(150_000_000, 2_000_000_050, 2));
    // szDecimals 0: whole units, eight price decimals.
    assert!(!off_spot_grid(100_000_000, 1, 0));
    assert!(off_spot_grid(50_000_000, 100, 0));
}

/// The reviewed pair is re-checked at execution, whatever the manifest's validation path was.
#[test]
fn a_spot_sale_position_outside_the_reviewed_pair_is_refused() {
    let mut other = sale();
    other.asset = 10150;
    let mut elsewhere = composed();
    elsewhere[0].vars.insert("asset".into(), "10150".into());
    assert!(spot_sale_order(&wire(&other), "1104", &elsewhere).is_err());
    let mut scaled = composed();
    scaled[0]
        .vars
        .insert("sz_scale_factor".into(), "100000".into());
    assert!(spot_sale_order(&wire(&sale()), "1104", &scaled).is_err());
}

/// HyperCore's five-significant-figure price rule is refused in plain words before anything is sent.
#[test]
fn a_floor_with_more_than_five_significant_figures_is_refused_plainly() {
    assert!(within_significant_figures(2_000_000_000)); // 20
    assert!(within_significant_figures(3_543_200_000)); // 35.432
    assert!(within_significant_figures(1_234_500)); // 0.012345
    assert!(within_significant_figures(12_345_600_000_000)); // 123456, whole
    assert!(!within_significant_figures(3_543_210_000)); // 35.4321
    assert!(!within_significant_figures(1_234_560)); // 0.0123456
    let mut o = sale();
    o.limitPx = 3_543_210_000;
    let Err(e) = spot_sale_order(&wire(&o), "1104", &composed()) else {
        panic!("accepted");
    };
    let e = e.to_string();
    assert!(e.contains("35.4321 USDC"), "{e}");
    assert!(
        e.contains("at most 5 digits") && e.contains("as precise as"),
        "{e}"
    );
    assert!(!e.contains("unverified"), "{e}");
}
