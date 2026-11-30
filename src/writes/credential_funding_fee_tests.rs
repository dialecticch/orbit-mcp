//! Package access reports what its steps pay at the bid, beside the budget at twice it, and stays within the approved cap as gas moves.
use super::tests::fixture;
use super::*;

#[tokio::test]
async fn the_steps_say_what_they_pay_at_the_bid() {
    let f = fixture().await;
    let amount = U256::from(200_000_000_000_000u64);
    let plan = prepare(&f.ctx, &f.identity, amount).await.unwrap();
    let now = plan.fees_at_bid.expect("priced at the bid");
    assert!(!now.is_zero() && now <= plan.fees, "{now} vs {}", plan.fees);
    // The approved cap: the approval's own rule (+10%) over the budget.
    let cap = crate::tools::credential_tools::fee_cap_for(plan.fees).unwrap();
    // Gas up by half, and down by a fifth: still within that cap.
    for price in [1_500_000_000u128, 800_000_000] {
        f.rpc.lock().unwrap().price = price;
        let later = prepare(&f.ctx, &f.identity, amount).await.unwrap();
        assert!(later.fees_at_bid.unwrap() <= cap, "price {price}");
    }
}
