//! The guardian's two levels agree across setup's own surfaces.
use super::*;
use crate::truth::Tri;
use alloy::primitives::{U256, address};

const G: alloy::primitives::Address = address!("00000000000000000000000000000000000000a1");
const PRICE: u128 = 1_000_000_000;

fn check(balance: Tri<U256>, price: Tri<u128>) -> Check {
    key_gas_check(GasRole::Guardian, Some(G), &balance, &price, None)
        .expect("a guardian is resolvable")
}

fn floor() -> U256 {
    gas_floor_wei(GasRole::Guardian, PRICE)
}

/// The onboarding fact and the verify_setup check give the same answer
/// for the guardian at every level.
#[test]
fn the_onboarding_fact_and_the_check_agree_on_both_levels() {
    let one = one_pause_wei(PRICE);
    for balance in [
        U256::ZERO,
        one - U256::from(1u64),
        one,
        floor() - U256::from(1u64),
        floor(),
    ] {
        let ok = check(Tri::Known(balance), Tri::Known(PRICE)).status == CheckStatus::Ok;
        assert_eq!(
            gas_sufficiency(GasRole::Guardian, balance, Some(PRICE)).as_tri(),
            &Tri::Known(ok),
            "{balance}"
        );
        assert_eq!(guardian_reserve(balance, PRICE).can_act(), ok, "{balance}");
    }
}
