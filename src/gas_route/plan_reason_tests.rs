//! A route that can't be planned says why. A wallet too low for Relay's
//! deposit says how much more it needs on the source network; a revert with the
//! funds there and a failed network read each keep their own words, and only the
//! read failure says to try again.
use super::*;

async fn plan(f: &super::tests::Fixture) -> std::result::Result<Value, PlanError> {
    prepare_capped(
        &f.ctx,
        &f.routes,
        "base",
        "hyperevm",
        Role::Operator,
        None,
        None,
        None,
    )
    .await
}

const BASE_PRICE: u128 = 1_000_000_000;

#[tokio::test]
async fn a_wallet_too_low_for_the_deposit_says_how_much_more_on_base() {
    // About 0.0008 ETH on Base, Relay's deposit worth 0.001 ETH, and the node
    // refuses the simulation for want of funds.
    let f = super::tests::fixture().await;
    let value = U256::from(10u128.pow(15));
    f.set_relay_value(value);
    let balance = U256::from(8 * 10u128.pow(14));
    f.set_base_payer_balance(balance);
    f.set_base_call_failure(None, true, false);
    let err = plan(&f).await.unwrap_err();
    // value + one action's gas at twice today's price (the stub's Base data
    // fee is zero) + the reserve the agent keeps there − its balance.
    let fee = U256::from(crate::setup::ACTION_GAS_UNITS * BASE_PRICE * 2);
    let reserve = gas_floor_wei(GasRole::Operator, BASE_PRICE);
    let need = value + fee + reserve - balance;
    assert_eq!(need, U256::from(62 * 10u128.pow(14)));
    let PlanError::Underfunded(m) = &err else {
        panic!("{err:?}");
    };
    assert!(m.contains("0.0062 ETH more"), "{m}");
    // The same figures travel as numbers for the Base-wallet check.
    assert_eq!((m.balance, m.need), (balance, need));
    assert!(m.contains("agent's wallet on Base"), "{m}");
    assert!(m.contains("HyperEVM"), "{m}");
    assert!(!m.contains("right now") && !m.contains("would fail"), "{m}");
    assert!(native::ids(&dir(&f.ctx)).unwrap_or_default().is_empty());
    // Funded with that amount, the same route is planned.
    f.set_base_payer_balance(balance + need);
    plan(&f).await.unwrap();
}

#[tokio::test]
async fn a_revert_with_the_funds_there_keeps_its_own_words() {
    let f = super::tests::fixture().await;
    f.set_base_call_failure(Some("execution reverted"), false, false);
    let err = plan(&f).await.unwrap_err();
    let PlanError::Other(m) = &err else {
        panic!("{err:?}");
    };
    assert!(m.contains("The gas transfer would fail on Base"), "{m}");
}

#[tokio::test]
async fn a_failed_balance_read_says_try_again() {
    let f = super::tests::fixture().await;
    f.set_base_call_failure(Some("execution reverted"), false, true);
    let err = plan(&f).await.unwrap_err();
    let PlanError::Transient(m) = &err else {
        panic!("{err:?}");
    };
    assert!(m.contains("Try again in a moment"), "{m}");
}

#[tokio::test]
async fn the_reserve_refusal_says_how_much_more() {
    let f = super::tests::fixture().await;
    // Enough for the deposit, not for its fee and the reserve after it.
    let balance = U256::from(10u128.pow(15));
    f.set_base_payer_balance(balance);
    let err = plan(&f).await.unwrap_err();
    let PlanError::Reserve(m) = &err else {
        panic!("{err:?}");
    };
    // value 0.001 + fee (40,000 gas at twice today's price) + reserve
    // 0.0036 − 0.001 = 0.00368, rounded up.
    assert!(m.contains("always keeps for its own gas"), "{m}");
    assert!(m.contains("it needs 0.0037 ETH more"), "{m}");
    assert_eq!(m.balance, balance);
    assert!(m.need > U256::ZERO && m.need < U256::from(37 * 10u128.pow(14)));
    assert!(m.contains("agent's wallet on Base"), "{m}");
}

#[tokio::test]
async fn a_node_error_that_is_not_a_revert_says_try_again() {
    // A rate limit answered as an error body, with the funds there, is the
    // node's trouble: never "would fail".
    let f = super::tests::fixture().await;
    f.set_base_call_failure(Some("limit exceeded"), false, false);
    let err = plan(&f).await.unwrap_err();
    let PlanError::Transient(m) = &err else {
        panic!("{err:?}");
    };
    assert!(m.contains("Try again in a moment"), "{m}");
    // A node that says it reverted is still a revert.
    f.set_base_call_failure(Some("execution reverted: no"), false, false);
    assert!(matches!(plan(&f).await, Err(PlanError::Other(_))));
}

#[tokio::test]
async fn an_unreadable_simulation_answer_says_try_again() {
    // A transport error (not a node's error body) with the balance and price
    // readable.
    let f = super::tests::fixture().await;
    f.set_base_call_garbled();
    let err = plan(&f).await.unwrap_err();
    let PlanError::Transient(m) = &err else {
        panic!("{err:?}");
    };
    assert!(m.contains("couldn't reach Base"), "{m}");
}

#[test]
fn relay_trouble_that_can_pass_says_try_again() {
    for why in [
        "Relay is unreachable right now",
        "Relay's answer was interrupted",
        "Relay answered HTTP 429",
        "Relay answered HTTP 503",
    ] {
        assert!(
            matches!(relay_refusal(why.into()), PlanError::Transient(_)),
            "{why}"
        );
    }
    assert!(matches!(
        relay_refusal("Relay answered HTTP 400".into()),
        PlanError::Other(_)
    ));
}
