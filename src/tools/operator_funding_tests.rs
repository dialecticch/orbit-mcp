//! The one Base figure, from each later network's own setup estimate.
use super::{advice_only_with_an_amount, high_fees_advice, setup_shortfall};
use alloy::primitives::U256;
use serde_json::json;

#[test]
fn a_complete_estimate_gives_its_shortfall() {
    let block = json!({"balance_wei":"100","shortfall_wei":"40","known_shortfall_wei":"40","recommended_initial_wei":"30"});
    assert_eq!(setup_shortfall(&block), Ok(U256::from(40u64)));
    // The starting recommendation, net of the balance, is the floor.
    let block = json!({"balance_wei":"10","shortfall_wei":"40","known_shortfall_wei":"40","recommended_initial_wei":"90"});
    assert_eq!(setup_shortfall(&block), Ok(U256::from(80u64)));
}

#[test]
fn an_incomplete_or_unavailable_estimate_is_never_a_figure() {
    let partial = json!({"balance_wei":"0","shortfall_wei":null,"known_shortfall_wei":"40"});
    assert!(setup_shortfall(&partial).is_err());
    let gone = json!({"unavailable":"Funding estimate timed out"});
    assert_eq!(
        setup_shortfall(&gone),
        Err("Funding estimate timed out".to_string())
    );
    assert!(setup_shortfall(&json!({})).is_err());
}

/// Until the setup approval has been sent, the agent's figure carries it, priced from the
/// measured budget at the live price (with the L1 data fee); afterwards nothing more is asked for setup.
#[test]
fn the_setup_approval_is_in_the_agents_figure() {
    const SRC: &str = include_str!("operator_funding.rs");
    let prod = SRC.split("#[cfg(all(test").next().unwrap();
    let row = &prod[prod.find("let setup_row = async {").unwrap()..];
    let row = &row[..row.find("};").unwrap()];
    assert!(row.contains("if setup_complete"));
    assert!(row.contains("SETUP_APPROVAL_GAS"));
    assert!(row.contains("quote_budget("));
    // Measured 1,013,559 gas for the free-tier corridor batch; the budget is about twice that.
    const { assert!(super::SETUP_APPROVAL_GAS >= 2 * 1_000_000) };
    const { assert!(super::SETUP_APPROVAL_GAS <= 3_000_000) };
}

/// The figure funds the need at the ceiling: the estimate's own ceiling extra (the today-priced
/// parts, once), never a blanket doubling; nothing needed stays nothing.
#[test]
fn the_figure_funds_the_need_at_the_ceiling_once() {
    use super::setup_shortfall_ceiling;
    let block = json!({"balance_wei":"0","shortfall_wei":"100","known_shortfall_wei":"100","ceiling_extra_wei":"30"});
    assert_eq!(setup_shortfall_ceiling(&block), Ok(U256::from(130u64)));
    let none = json!({"balance_wei":"500","shortfall_wei":"0","known_shortfall_wei":"0","ceiling_extra_wei":"30"});
    assert_eq!(setup_shortfall_ceiling(&none), Ok(U256::ZERO));
}

/// The key is free, so the funding figure never includes package access (structural check of
/// `observe_operator_funding`).
#[test]
fn package_access_is_never_in_the_funding_figure() {
    const SRC: &str = include_str!("operator_funding.rs");
    let prod = SRC.split("#[cfg(all(test").next().unwrap();
    assert!(prod.contains("let package_access_included: Option<U256> = None;"));
    for gone in [
        "package_access_rows",
        "credential_allowance",
        "credential_preparation",
        "estimate_allowance",
    ] {
        assert!(!prod.contains(gone), "{gone}");
    }
}

/// "This amount" is only said where the same answer names one.
#[test]
fn the_advice_to_wait_is_only_given_beside_an_amount() {
    let advice = high_fees_advice("hyperevm", false);
    for amount in ["send_amount", "known_shortfall_amount"] {
        let mut v = json!({"fees_unusually_high": advice, amount: "0.0068"});
        advice_only_with_an_amount(&mut v);
        assert_eq!(v["fees_unusually_high"], json!(advice), "{amount}");
    }
    let mut v = json!({"fees_unusually_high": advice});
    advice_only_with_an_amount(&mut v);
    assert!(v["fees_unusually_high"].is_null(), "{v}");
}
