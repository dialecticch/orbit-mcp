//! The watchdog's guardian health line is the shared producer's,
//! and it agrees with `verify_setup` and the protection plan at every level.
use super::*;
use orbit_mcp::setup::{
    CheckStatus, GasReserve, GasRole, gas_floor_wei, key_gas_check, one_pause_wei,
};
use orbit_mcp::truth::Tri;

const PRICE: u128 = 1_000_000_000;

#[test]
fn one_pause_affordable_but_below_the_reserve_is_healthy_with_an_advisory() {
    let one = one_pause_wei(PRICE);
    let level = guardian_reserve_verdict(PRICE, one).expect("healthy");
    assert_eq!(level, GasReserve::BelowReserve);
    assert!(level.top_up_advised(), "the advisory is raised");
    // A gas rise that only eats into the reserve does not flap.
    let funded = gas_floor_wei(GasRole::Guardian, PRICE);
    assert!(guardian_reserve_verdict(PRICE + PRICE / 10, funded).is_ok());
}

#[test]
fn one_pause_not_affordable_is_unhealthy() {
    let one = one_pause_wei(PRICE);
    let err = guardian_reserve_verdict(PRICE, one - U256::from(1u64)).unwrap_err();
    assert!(err.to_string().contains("one pause"), "{err}");
    assert!(guardian_reserve_verdict(0, U256::MAX).is_err(), "no price");
}

#[test]
fn the_watchdog_verify_setup_and_the_plan_give_the_same_answer() {
    let one = one_pause_wei(PRICE);
    let full = gas_floor_wei(GasRole::Guardian, PRICE);
    let guardian = Address::repeat_byte(3);
    for balance in [
        U256::ZERO,
        one - U256::from(1u64),
        one,
        full - U256::from(1u64),
        full,
        full * U256::from(2u64),
    ] {
        let watchdog = guardian_reserve_verdict(PRICE, balance);
        let check = key_gas_check(
            GasRole::Guardian,
            Some(guardian),
            &Tri::Known(balance),
            &Tri::Known(PRICE),
            None,
        )
        .unwrap();
        let (amount, cap) =
            orbit_mcp::writes::guardian_funding::funding_amounts(balance, PRICE, PRICE * 2);
        // The alert: unhealthy here is `missing` there.
        assert_eq!(
            watchdog.is_ok(),
            check.status == CheckStatus::Ok,
            "{balance}: {}",
            check.detail
        );
        // The advisory: below the reserve is a top-up the plan offers, to
        // the reserve at its ceiling, which is also its disclosed cap.
        let advised = watchdog.as_ref().map_or(true, |l| l.top_up_advised());
        assert_eq!(advised, !amount.is_zero(), "{balance}");
        assert_eq!(
            check.detail.contains("ADVISORY"),
            watchdog.is_ok() && advised,
            "{balance}: {}",
            check.detail
        );
        if !amount.is_zero() {
            assert_eq!(
                amount,
                gas_floor_wei(GasRole::Guardian, PRICE * 2) - balance
            );
            assert_eq!(cap, amount);
            // Funded so, the guardian is at its full reserve until gas doubles.
            assert_eq!(
                orbit_mcp::setup::guardian_reserve(balance + amount, PRICE * 2),
                GasReserve::Funded
            );
        }
    }
}

/// A read that failed (or no gas price) is never worded as a
/// guardian that cannot pay; only a measured shortfall asks for gas.
#[test]
fn an_unchecked_reserve_never_reads_as_cannot_pay() {
    let short = guardian_reserve_verdict(PRICE, U256::ZERO).unwrap_err();
    assert!(latched_waiting(&short).contains("waiting for guardian gas"));
    for unchecked in [
        guardian_reserve_verdict(0, U256::MAX).unwrap_err(),
        eyre::eyre!(
            "Guardian native gas reserve could not be checked: the balance read failed (timeout)"
        ),
    ] {
        let text = latched_waiting(&unchecked);
        assert!(text.contains("could not be checked"), "{text}");
        assert!(!text.contains("waiting for guardian gas"), "{text}");
    }
}
