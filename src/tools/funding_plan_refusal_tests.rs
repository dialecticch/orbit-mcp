//! Each reason a gas route couldn't be planned reads as itself in the spending plan, with a
//! code to route on; only a failed network read says to try again.
use super::*;
use crate::gas_route::PlanError;

#[test]
fn each_route_refusal_has_its_own_words_and_code() {
    let short = "The agent's wallet on Base doesn't hold enough to move gas to Ethereum: it needs 0.0062 ETH more there, including the small amount it always keeps for its own gas. Add it to the agent's wallet on Base, then try again. Nothing was sent.";
    let r = route_refused("Ethereum", PlanError::Underfunded(short.into()));
    assert_eq!(r.message, short);
    assert_eq!((r.code, r.retry), (Some("source_gas_short"), Some(false)));

    let r = route_refused(
        "Ethereum",
        PlanError::Reserve("needs 0.0037 ETH more".into()),
    );
    assert_eq!(r.message, "needs 0.0037 ETH more");
    assert_eq!(r.code, Some("source_reserve_short"));

    let r = route_refused("Ethereum", PlanError::AboveCap("costs more".into()));
    assert_eq!(
        (r.code, r.message.as_str()),
        (Some("above_approved_plan"), "costs more")
    );

    let r = route_refused(
        "Ethereum",
        PlanError::Other("The gas transfer would fail on Base right now; nothing was sent.".into()),
    );
    assert_eq!(
        r.message,
        "Orbit couldn't plan the gas for Ethereum: the gas transfer would fail on Base."
    );
    assert_eq!((r.code, r.retry), (Some("gas_route_refused"), Some(false)));

    let r = route_refused(
        "Ethereum",
        PlanError::Transient("Source balance unavailable".into()),
    );
    assert_eq!(
        r.message,
        "Orbit couldn't price the gas for Ethereum right now. Try again in a moment."
    );
    assert_eq!(
        (r.code, r.retry),
        (Some("gas_price_unavailable"), Some(true))
    );

    // Only the transient one says to try again in a moment.
    for e in [
        PlanError::Underfunded(short.into()),
        PlanError::Reserve("x".into()),
        PlanError::AboveCap("x".into()),
        PlanError::Other("Relay is unreachable".into()),
    ] {
        assert!(!route_refused("Ethereum", e).message.contains("in a moment"));
    }
}

#[test]
fn the_tool_error_carries_the_code_and_plain_refusals_carry_none() {
    let r = route_refused("Ethereum", PlanError::Transient("x".into()));
    let e = r.to_mcp();
    assert_eq!(
        e.data,
        Some(json!({"code": "gas_price_unavailable", "retry": true}))
    );
    assert_eq!(e.message, r.message);
    let plain = PlanRefused::from("Your agent's wallet isn't set up yet.");
    assert_eq!(plain.to_mcp().data, None);
    assert!(plain.contains("isn't set up"));
}

#[test]
fn a_wrapped_reason_drops_right_now_and_nothing_was_sent() {
    let r = route_refused(
        "Ethereum",
        PlanError::Other("The gas transfer would fail on Base right now; nothing was sent.".into()),
    );
    assert_eq!(
        r.message,
        "Orbit couldn't plan the gas for Ethereum: the gas transfer would fail on Base."
    );
}

#[tokio::test]
async fn a_low_agent_wallet_refuses_the_plan_with_source_gas_short() {
    // The call the spending plan makes for a later network (gas from Base, the line's need, no
    // cap), from the agent's wallet, and the refusal get_funding_plan returns for it.
    let f = crate::gas_route::tests::fixture().await;
    *f.service.inner.pipeline.write().unwrap() = f.ctx.clone();
    f.set_base_payer_balance(U256::from(8 * 10u128.pow(14)));
    f.set_base_call_failure(None, true, false);
    let args = super::super::gas_route_tools::PrepareGasRouteArgs {
        to_chain: "hyperevm".into(),
        recipient: None,
        from_chain: Some(BASE.into()),
        safe: None,
    };
    let e = f
        .service
        .plan_gas_route_capped(&f.routes, args, |_, _, _| async { None }, None, None, None)
        .await
        .unwrap_err();
    let refused = route_refused("HyperEVM", e).to_mcp();
    assert_eq!(
        refused.data,
        Some(json!({"code": "source_gas_short", "retry": false}))
    );
    assert!(
        refused.message.contains("0.0062 ETH more"),
        "{}",
        refused.message
    );
    assert!(refused.message.contains("agent's wallet on Base"));
}

/// A gas move waiting because the agent's wallet on Base is short is the owner's step, not
/// "nothing for you to do": the waiting step names where to send, how much, and on which network.
#[test]
fn a_gas_move_short_on_its_source_names_the_owners_funding_step() {
    let operator = alloy::primitives::Address::repeat_byte(0xad);
    let short = crate::gas_route::Short {
        message: "The agent's wallet on Base doesn't hold enough to move gas to Ethereum: it needs 0.0064 ETH more there, including the small amount it always keeps for its own gas. Add it to the agent's wallet on Base, then try again. Nothing was sent.".into(),
        balance: alloy::primitives::U256::from(1u64),
        need: alloy::primitives::U256::from(6_400_000_000_000_000u64),
    };
    let step = source_short_step("gas_route:mainnet", "base", operator, &short);
    assert_eq!(step["id"], "gas_route:mainnet");
    assert_eq!(step["state"], "waiting");
    assert_eq!(step["why"], short.message.as_str());
    let f = &step["source_funding"];
    assert_eq!(f["chain"], "base");
    assert_eq!(f["address"], operator.to_checksum(None));
    assert_eq!(f["shortfall_wei"], "6400000000000000");
    assert_eq!(
        f["amount"],
        crate::gas_route::native_units("base", short.need)
    );
}

/// "Above the plan you approved" never stands alone: that nothing was sent follows, and either the
/// time of the next check or that the agent has to check again.
#[test]
fn a_step_above_the_plan_says_that_nothing_was_sent() {
    let why = "Network fees on HyperEVM are unusually high right now, above the plan you approved.";
    let at = 1_800_000_000;
    let step = above_plan_step("gas_route:hyperevm", why, Some(at));
    assert_eq!(
        step["why"],
        format!(
            "{why} Nothing was sent. Next check at {}.",
            crate::tools::plan_fee_wait::time(at)
        )
    );
    let step = above_plan_step("gas_route:hyperevm", why, None);
    assert_eq!(
        step["why"],
        format!(
            "{why} Nothing was sent. Check again later with the same plan; it goes on once costs are lower."
        )
    );
}
