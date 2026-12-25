//! A guardian line priced before the Safe existed is priced again at the line's own gas
//! ceiling. That ceiling follows gas down (twice today's price) and never rises past the
//! line's, so gas falling lowers the caps, gas moving within the ceiling never raises them,
//! and only a rise past it doesn't fit.
use super::tests::fixture;
use super::*;

#[tokio::test]
async fn gas_falling_lowers_the_line_caps_and_never_raises_them() {
    use crate::setup::{GasRole, gas_floor_wei};
    let f = fixture().await;
    let guardian = Address::repeat_byte(3);
    let (cap, fee, _reserve, ceiling) = pre_setup_caps(&f.ctx, "mainnet", guardian)
        .await
        .unwrap()
        .expect("the guardian needs gas");
    assert_eq!(ceiling, 2_000_000_000, "twice the observed price");
    assert_eq!(cap, gas_floor_wei(GasRole::Guardian, ceiling));
    for price in [250_000_000u128, 800_000_000, 1_500_000_000, 2_000_000_000] {
        f.rpc.lock().unwrap().price = price;
        let plan = prepare_within(&f.ctx, &f.identity, Reviewed::ceiling(Some(ceiling)))
            .await
            .unwrap();
        // The guardian holds nothing here: the cap is its reserve at twice
        // today's price, never past the line's ceiling.
        let expected = gas_floor_wei(GasRole::Guardian, ceiling.min(2 * price));
        assert_eq!(
            plan["amount_cap_raw"],
            expected.to_string(),
            "price {price}"
        );
        assert!(expected <= cap, "price {price}");
        let budget: U256 = plan["fee_budget_raw"].as_str().unwrap().parse().unwrap();
        assert!(budget <= fee, "price {price}");
        if 2 * price >= ceiling {
            assert_eq!(plan["amount_cap_raw"], cap.to_string(), "price {price}");
            assert_eq!(budget, fee, "price {price}");
        }
        let amount: U256 = plan["amount_raw"].as_str().unwrap().parse().unwrap();
        assert!(amount <= expected, "price {price}");
    }
    // Past the ceiling the planner prices at twice the new price: above the
    // line's fee cap, so the plan stops on it as a cost rise.
    f.rpc.lock().unwrap().price = 2_500_000_000;
    let plan = prepare_within(&f.ctx, &f.identity, Reviewed::ceiling(Some(ceiling)))
        .await
        .unwrap();
    let above: U256 = plan["fee_budget_raw"].as_str().unwrap().parse().unwrap();
    assert!(above > fee);
}

/// An unreadable gas price (an RPC error, or a price of zero) prices nothing under a
/// reviewed ceiling: no plan, no cap computed from zero. The approved plan stands.
#[tokio::test]
async fn an_unreadable_gas_price_prices_nothing() {
    let f = fixture().await;
    let line = Reviewed::ceiling(Some(2_000_000_000));
    f.rpc.lock().unwrap().price = 0;
    let zero = prepare_within(&f.ctx, &f.identity, line).await.unwrap_err();
    assert!(zero.contains("gas price"), "{zero}");
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.price = 1_000_000_000;
        rpc.price_unreadable = true;
    }
    let unread = prepare_within(&f.ctx, &f.identity, line).await.unwrap_err();
    assert!(unread.contains("gas price"), "{unread}");
    assert!(inspect_within(&f.ctx, &f.identity, line).await.is_err());
}

/// A spending-plan guardian line on Base keeps its fee cap while today's fee fits it, so a
/// small rise in Base's data fee gives exactly the approved caps; today's fee past the cap
/// gives a budget above it, which the line refuses as a cost rise.
#[tokio::test]
async fn a_base_data_fee_rise_within_the_line_fee_cap_keeps_it() {
    let l1 = U256::from(10u64.pow(9));
    let f = super::tests::base_fixture(l1).await;
    let guardian = Address::repeat_byte(3);
    let (cap, fee, _reserve, ceiling) = pre_setup_caps(&f.ctx, "base", guardian)
        .await
        .unwrap()
        .expect("the guardian needs gas");
    let line = Reviewed {
        gas_price: Some(ceiling),
        fee_budget: Some(fee),
        bid: None,
        replaces: None,
    };
    f.rpc.lock().unwrap().l1_fee = l1 + l1 / U256::from(100u64);
    let plan = prepare_within(&f.ctx, &f.identity, line).await.unwrap();
    assert_eq!(plan["fee_budget_raw"], fee.to_string(), "{plan}");
    let amount: U256 = plan["amount_raw"].as_str().unwrap().parse().unwrap();
    assert!(amount <= cap);
    // Without the line's fee cap the same read is above it.
    let plain = prepare_within(&f.ctx, &f.identity, Reviewed::ceiling(Some(ceiling)))
        .await
        .unwrap();
    let above: U256 = plain["fee_budget_raw"].as_str().unwrap().parse().unwrap();
    assert!(above > fee);
    // Today's fee, counted once, one wei over the cap.
    let execution = U256::from(TRANSFER_GAS) * U256::from(ceiling);
    f.rpc.lock().unwrap().l1_fee = fee - execution + U256::from(1u64);
    let plan = prepare_within(&f.ctx, &f.identity, line).await.unwrap();
    let past: U256 = plan["fee_budget_raw"].as_str().unwrap().parse().unwrap();
    assert!(past > fee);
}
