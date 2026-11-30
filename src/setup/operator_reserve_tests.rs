//! The operator's two levels: blocking only when it cannot pay for ONE action;
//! under the three-action reserve is `ok` with an advisory. Every surface
//! agrees through `gas_reserve`.
use super::*;
use crate::truth::Tri;
use alloy::primitives::{U256, address};

const OP: alloy::primitives::Address = address!("00000000000000000000000000000000000000c1");
const PRICE: u128 = 1_000_000_000;

fn check(balance: U256, price: u128) -> Check {
    key_gas_check(
        GasRole::Operator,
        Some(OP),
        &Tri::Known(balance),
        &Tri::Known(price),
        None,
    )
    .expect("an operator is resolvable")
}

fn floor() -> U256 {
    gas_floor_wei(GasRole::Operator, PRICE)
}

#[test]
fn one_action_is_the_measured_units_at_the_price() {
    assert_eq!(
        one_action_wei(PRICE),
        U256::from(ACTION_GAS_UNITS) * U256::from(PRICE)
    );
    assert_eq!(GasRole::Operator.one_unit_wei(PRICE), one_action_wei(PRICE));
    assert_eq!(GasRole::Guardian.one_unit_wei(PRICE), one_pause_wei(PRICE));
    assert!(one_action_wei(PRICE) < floor(), "the floor is a reserve");
}

#[test]
fn zero_is_missing() {
    let c = check(U256::ZERO, PRICE);
    assert_eq!(c.status, CheckStatus::Missing);
    assert!(c.fix.is_some());
    assert_eq!(operator_reserve(U256::ZERO, PRICE), GasReserve::CannotAct);
}

#[test]
fn below_one_action_is_missing_with_the_one_action_wording() {
    let c = check(one_action_wei(PRICE) - U256::from(1u64), PRICE);
    assert_eq!(c.status, CheckStatus::Missing);
    assert!(
        c.detail.contains("less than one action costs")
            && c.detail.contains("cannot broadcast an action now")
            && c.detail.contains("Its full reserve is")
            && c.detail.contains("(3 actions)"),
        "{}",
        c.detail
    );
    assert!(!c.detail.contains("pause"), "{}", c.detail);
    let fix = c.fix.clone().expect("a remedy is named");
    assert!(fix.action.contains(&OP.to_checksum(None)), "{}", fix.action);
    assert!(
        !assemble("m", "base", vec![green(), c]).ready,
        "still scored"
    );
}

fn green() -> Check {
    Check {
        requirement: "not_paused".into(),
        status: CheckStatus::Ok,
        detail: "ok".into(),
        fix: None,
        out_of_scope: None,
    }
}

#[test]
fn between_one_action_and_the_floor_is_ok_with_an_advisory_and_no_fix() {
    for balance in [one_action_wei(PRICE), floor() - U256::from(1u64)] {
        let c = check(balance, PRICE);
        assert_eq!(c.status, CheckStatus::Ok, "{balance}: {}", c.detail);
        assert!(c.fix.is_none(), "an advisory is not a fix");
        assert!(
            c.detail
                .contains(&format!("ADVISORY: {OPERATOR_TOP_UP_ADVISORY}")),
            "{}",
            c.detail
        );
        assert_eq!(operator_reserve(balance, PRICE), GasReserve::BelowReserve);
        // It does not block `ready`.
        assert!(assemble("m", "base", vec![green(), c]).ready);
    }
}

#[test]
fn at_the_floor_is_ok_without_an_advisory() {
    let c = check(floor(), PRICE);
    assert_eq!(c.status, CheckStatus::Ok);
    assert!(c.fix.is_none());
    assert!(!c.detail.contains("ADVISORY"), "{}", c.detail);
    assert_eq!(operator_reserve(floor(), PRICE), GasReserve::Funded);
}

#[test]
fn a_zero_price_cannot_act() {
    assert_eq!(operator_reserve(U256::MAX, 0), GasReserve::CannotAct);
    assert_eq!(check(U256::MAX, 0).status, CheckStatus::Missing);
    assert_eq!(
        gas_sufficiency(GasRole::Operator, U256::MAX, Some(0)).as_tri(),
        &Tri::Known(false)
    );
}

/// The onboarding fact and the verify_setup check give the same answer for
/// the operator at every level, the in-between balance included.
#[test]
fn gas_sufficiency_and_the_check_agree_on_both_levels() {
    let one = one_action_wei(PRICE);
    for balance in [
        U256::ZERO,
        one - U256::from(1u64),
        one,
        floor() - U256::from(1u64),
        floor(),
    ] {
        let ok = check(balance, PRICE).status == CheckStatus::Ok;
        assert_eq!(
            gas_sufficiency(GasRole::Operator, balance, Some(PRICE)).as_tri(),
            &Tri::Known(ok),
            "{balance}"
        );
        assert_eq!(operator_reserve(balance, PRICE).can_act(), ok, "{balance}");
    }
}

/// The user-facing sentence: no units, no code.
#[test]
fn the_operator_advisory_is_owner_words() {
    assert_eq!(
        GasRole::Operator.top_up_advisory(),
        OPERATOR_TOP_UP_ADVISORY
    );
    assert_eq!(
        GasRole::Guardian.top_up_advisory(),
        GUARDIAN_TOP_UP_ADVISORY
    );
    for banned in ["wei", "gas units", "`", "operator", "0x"] {
        assert!(!OPERATOR_TOP_UP_ADVISORY.contains(banned), "{banned}");
    }
}
