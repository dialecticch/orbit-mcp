//! Adversarial cases for the CoreWriter numerator (pinned rule); a child of
//! `pipeline` because `core_perp` is private to it.
use super::core_perp::{CoreLimitOrder, leverage_numerator};
use alloy::primitives::U256;
use serde_json::json;

/// Numerator edge cases beyond the pinned worked example.
#[test]
fn numerator_flag_handling_and_inventory_refusals() {
    let order = CoreLimitOrder {
        asset: 1,
        isBuy: true,
        limitPx: 3_050_000_000,
        sz: 100_000_000,
        reduceOnly: false,
        tif: 2,
        cloid: 1,
    };
    let mark = U256::from(3_000_000_000u64);
    let ok =
        json!([{"coin": "ETH", "children": [], "isTrigger": false, "limitPx": "3100", "sz": "1"}]);
    let with_flag = json!([{"coin": "ETH", "children": [], "isTrigger": false, "limitPx": "3100", "sz": "1", "reduceOnly": false}]);
    assert_eq!(
        leverage_numerator(U256::ZERO, &ok, &order, mark).unwrap(),
        leverage_numerator(U256::ZERO, &with_flag, &order, mark).unwrap(),
        "a missing flag counts as non-reduce-only"
    );
    let null_flag = json!([{"coin": "ETH", "children": [], "isTrigger": false, "limitPx": "3100", "sz": "1", "reduceOnly": null}]);
    assert_eq!(
        leverage_numerator(U256::ZERO, &null_flag, &order, mark).unwrap(),
        leverage_numerator(U256::ZERO, &ok, &order, mark).unwrap()
    );
    let string_flag = json!([{"coin": "ETH", "children": [], "isTrigger": false, "limitPx": "3100", "sz": "1", "reduceOnly": "true"}]);
    assert!(
        leverage_numerator(U256::ZERO, &string_flag, &order, mark).is_err(),
        "string flag is malformed, not silently excluded"
    );
    let excluded = json!([{"coin": "ETH", "children": [], "isTrigger": false, "limitPx": "3100", "sz": "1", "reduceOnly": true}]);
    assert_eq!(
        leverage_numerator(U256::ZERO, &excluded, &order, mark).unwrap(),
        leverage_numerator(U256::ZERO, &json!([]), &order, mark).unwrap(),
        "reduce-only excluded"
    );
    assert!(
        leverage_numerator(
            U256::ZERO,
            &json!([{"children": [], "isTrigger": false, "limitPx": "1", "sz": "1"}]),
            &order,
            mark
        )
        .is_err(),
        "no market identity"
    );
    let big: Vec<serde_json::Value> = (0..1000)
        .map(|_| json!({"coin": "ETH", "children": [], "isTrigger": false, "limitPx": "1", "sz": "1"}))
        .collect();
    assert!(
        leverage_numerator(U256::ZERO, &json!(big), &order, mark).is_err(),
        "1000+ rows is an incomplete inventory"
    );
    assert!(leverage_numerator(U256::ZERO, &json!({"error": "429"}), &order, mark).is_err());
    // Position notional enters once through ntl_pos and the intent uses max(limit, mark).
    let low_limit = CoreLimitOrder {
        limitPx: 2_950_000_000,
        ..order.clone()
    };
    assert_eq!(
        leverage_numerator(U256::from(5u64), &json!([]), &low_limit, mark).unwrap(),
        leverage_numerator(
            U256::from(5u64),
            &json!([]),
            &CoreLimitOrder {
                limitPx: 3_000_000_000,
                ..order
            },
            mark
        )
        .unwrap()
    );
}
