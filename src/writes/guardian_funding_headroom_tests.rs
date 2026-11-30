//! The guardian is funded with headroom over its reserve at today's price, using the plan's
//! existing reviewed ceiling, and never at the cost of a new funding step.
use super::*;
use crate::setup::{GasReserve, GasRole, gas_floor_wei, guardian_reserve};

const PRICE: u128 = 1_000_000_000;

#[test]
fn the_target_is_the_reserve_at_the_reviewed_ceiling() {
    let balance = U256::from(1_000u64);
    let (amount, cap) = funding_amounts(balance, PRICE, PRICE * 2);
    assert_eq!(
        amount,
        gas_floor_wei(GasRole::Guardian, PRICE * 2) - balance
    );
    assert_eq!(cap, amount, "the amount is the disclosed cap, never more");
    // Gas can double before the guardian is under its reserve again.
    assert_eq!(
        guardian_reserve(balance + amount, PRICE * 2),
        GasReserve::Funded
    );
    assert_eq!(
        guardian_reserve(balance + amount, PRICE * 2 + 1),
        GasReserve::BelowReserve
    );
}

#[test]
fn a_guardian_at_its_reserve_is_not_topped_up() {
    let full = gas_floor_wei(GasRole::Guardian, PRICE);
    assert_eq!(
        funding_amounts(full, PRICE, PRICE * 2),
        (U256::ZERO, U256::ZERO)
    );
    // One wei under the reserve: the headroom target, not one wei.
    let (amount, _) = funding_amounts(full - U256::from(1u64), PRICE, PRICE * 2);
    assert_eq!(
        amount,
        gas_floor_wei(GasRole::Guardian, PRICE * 2) - full + U256::from(1u64)
    );
}

#[test]
fn headroom_never_asks_the_owner_for_more_than_plain_funding() {
    let (target, spot, fee, reserve) = (
        U256::from(200u64),
        U256::from(100u64),
        U256::from(10u64),
        U256::from(50u64),
    );
    // The agent wallet can pay the headroom and keep its reserve.
    assert_eq!(
        affordable_amount(target, spot, fee, reserve, U256::from(260u64)),
        target
    );
    // It cannot: plain funding, so no extra step is added.
    assert_eq!(
        affordable_amount(target, spot, fee, reserve, U256::from(259u64)),
        spot
    );
    assert_eq!(
        affordable_amount(target, spot, fee, reserve, U256::ZERO),
        spot
    );
    // Nothing to send stays nothing.
    assert_eq!(
        affordable_amount(U256::ZERO, U256::ZERO, U256::ZERO, reserve, U256::ZERO),
        U256::ZERO
    );
}

/// Headroom is chosen only when the agent wallet keeps its own reserve priced at the same
/// doubled gas, so a small gas rise after the send never makes readiness ask for funding.
#[test]
fn after_a_headroom_send_the_agent_wallet_stays_funded_on_a_gas_rise() {
    use crate::setup::{CheckStatus, key_gas_check};
    use crate::truth::Tri;
    let ceiling = PRICE * 2;
    let (target, _) = funding_amounts(U256::ZERO, PRICE, ceiling);
    let spot = gas_floor_wei(GasRole::Guardian, PRICE);
    let fee = U256::from(21_000u64) * U256::from(ceiling);
    let reserve_at_ceiling = gas_floor_wei(GasRole::Operator, ceiling);
    // Exactly enough for headroom: chosen. One wei less: plain funding.
    let exact = target + fee + reserve_at_ceiling;
    assert_eq!(
        affordable_amount(target, spot, fee, reserve_at_ceiling, exact),
        target
    );
    assert_eq!(
        affordable_amount(
            target,
            spot,
            fee,
            reserve_at_ceiling,
            exact - U256::from(1u64)
        ),
        spot
    );
    let left = exact - target - fee;
    for price in [PRICE, PRICE + PRICE / 10, ceiling] {
        let check = key_gas_check(
            GasRole::Operator,
            Some(alloy::primitives::Address::repeat_byte(4)),
            &Tri::Known(left),
            &Tri::Known(price),
            None,
        )
        .unwrap();
        assert_eq!(check.status, CheckStatus::Ok, "{price}: {}", check.detail);
    }
}
