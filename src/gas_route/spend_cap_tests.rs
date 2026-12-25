//! A route made under an approved funding-plan line never exceeds it: a quote
//! above the line refuses and makes no plan, and the plan's own ceiling is held
//! at the line's cap.
use super::*;

async fn capped(f: &super::tests::Fixture, cap: SpendCap) -> std::result::Result<Value, PlanError> {
    prepare_capped(
        &f.ctx,
        &f.routes,
        "base",
        "hyperevm",
        Role::Operator,
        None,
        None,
        Some(cap),
    )
    .await
}

fn plans(f: &super::tests::Fixture) -> usize {
    native::ids(&dir(&f.ctx)).map(|i| i.len()).unwrap_or(0)
}

#[tokio::test]
async fn a_quote_within_the_line_is_planned_and_held_at_its_cap() {
    let f = super::tests::fixture().await;
    let quote = U256::from(10u128.pow(15));
    f.set_relay_value(quote);
    // A cap between the quote and its usual ceiling holds the ceiling there.
    let cap = SpendCap {
        max_value: quote + U256::from(1u64),
        deliver: U256::MAX,
        fee: None,
    };
    let v = capped(&f, cap).await.unwrap();
    let id: B256 = v["plan_id"].as_str().unwrap().parse().unwrap();
    let plan = native::load::<Plan, Sent>(&dir(&f.ctx), id).unwrap().plan;
    assert_eq!(plan.max_value, cap.max_value);
    // Uncapped, the same quote gets the usual ceiling above it.
    let free = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Operator, None)
        .await
        .unwrap();
    assert!(raw_of(&free["max_value_raw"]) > cap.max_value);
}

fn raw_of(v: &Value) -> U256 {
    v.as_str().unwrap().parse().unwrap()
}

#[tokio::test]
async fn a_quote_above_the_line_refuses_and_plans_nothing() {
    let f = super::tests::fixture().await;
    let quote = U256::from(10u128.pow(15));
    f.set_relay_value(quote);
    let before = plans(&f);
    let err = capped(
        &f,
        SpendCap {
            max_value: quote - U256::from(1u64),
            deliver: U256::MAX,
            fee: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, PlanError::AboveCap(_)), "{err:?}");
    assert!(
        err.into_message()
            .contains("costs more than the plan you approved")
    );
    // Delivering more than the line allows refuses too.
    let err = capped(
        &f,
        SpendCap {
            max_value: U256::MAX,
            deliver: U256::from(1u64),
            fee: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, PlanError::NeedAboveCap(_)), "{err:?}");
    assert_eq!(plans(&f), before, "nothing was planned");
}

#[tokio::test]
async fn a_route_says_what_it_may_pay_now_and_from_what_balance() {
    // The plan names its destination network, the fee at today's price (never
    // above its budget at twice that) and the real balance.
    let f = super::tests::fixture().await;
    let v = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Operator, None)
        .await
        .unwrap();
    assert_eq!(v["to_chain_id"], 999);
    let now: U256 = v["fee_now_raw"].as_str().unwrap().parse().unwrap();
    let budget: U256 = v["fee_budget_raw"].as_str().unwrap().parse().unwrap();
    assert!(!now.is_zero() && now <= budget, "{now} {budget}");
    assert!(v["payer_balance_raw"].as_str().is_some());
    let id: B256 = v["plan_id"].as_str().unwrap().parse().unwrap();
    assert!(!was_signed(&f.ctx, id).unwrap(), "prepared, nothing signed");
}

#[tokio::test]
async fn a_rise_in_the_destination_need_within_the_headroom_stays_within_the_line() {
    // The line's delivery cap is the planner's own headroom rule (the
    // recipient's gas floor at twice today's destination price). The
    // destination's gas price then rises by half: the new delivery is still
    // within it, and a capped plan is made.
    let f = super::tests::fixture().await;
    let v = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Operator, None)
        .await
        .unwrap();
    let amount_out = raw_of(&v["amount_out_raw"]);
    let deliver_cap = raw_of(&v["deliver_cap_raw"]);
    assert!(deliver_cap > amount_out, "{deliver_cap} vs {amount_out}");
    // The line's value cap is the production one, from the same rule.
    let line = SpendCap {
        max_value: crate::onboard::funding_plan::route_amount_cap(&v).unwrap(),
        deliver: deliver_cap,
        fee: None,
    };
    let quoted = raw_of(&v["max_value_raw"]);
    assert!(line.max_value > quoted, "headroom on value too");
    // The destination's price rises by half, and Relay's value with it.
    let first_value = U256::from(10u128.pow(15));
    f.set_dest_price(super::tests::HYPER_PRICE * 3 / 2);
    f.set_relay_value(first_value * U256::from(3u8) / U256::from(2u8));
    let later = capped(&f, line).await.unwrap();
    let delivered = raw_of(&later["amount_out_raw"]);
    assert!(delivered > amount_out && delivered <= deliver_cap);
    // Past the headroom (more than double), it stops as a cost rise.
    f.set_dest_price(super::tests::HYPER_PRICE * 3);
    f.set_relay_value(first_value * U256::from(3u8));
    let err = capped(&f, line).await.unwrap_err();
    assert!(matches!(err, PlanError::NeedAboveCap(_)), "{err:?}");
}

#[tokio::test]
async fn the_send_holds_the_signed_worst_case_at_the_approved_fee_ceiling() {
    // The estimate is within the line, but by signing time the deposit needs more
    // gas: its worst case (gas limit at the signing price) would be above the
    // approved fee ceiling, so the send refuses before signing.
    let f = super::tests::fixture().await;
    let free = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Operator, None)
        .await
        .unwrap();
    let fee_now = raw_of(&free["fee_now_raw"]);
    let v = capped(
        &f,
        SpendCap {
            max_value: U256::MAX,
            deliver: U256::MAX,
            fee: Some(fee_now),
        },
    )
    .await
    .unwrap();
    let id: B256 = v["plan_id"].as_str().unwrap().parse().unwrap();
    f.set_base_gas_estimate(80_000);
    let err = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
        .await
        .unwrap_err();
    assert_eq!(err, FEE_ABOVE_PLAN);
    assert_eq!(f.base_send_count(), 0, "nothing was signed or sent");
    assert!(!was_signed(&f.ctx, id).unwrap());
    // As planned, it fits and is sent.
    f.set_base_gas_estimate(0);
    send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
        .await
        .unwrap();
    assert_eq!(f.base_send_count(), 1);
    // Signed and not yet settled is not final.
    assert!(!attempt_final(&f.ctx, id).unwrap());
}

#[tokio::test]
async fn an_unsigned_route_is_final_and_a_fee_above_the_line_plans_nothing() {
    let f = super::tests::fixture().await;
    let free = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Operator, None)
        .await
        .unwrap();
    let id: B256 = free["plan_id"].as_str().unwrap().parse().unwrap();
    assert!(attempt_final(&f.ctx, id).unwrap(), "never signed");
    let fee_now = raw_of(&free["fee_now_raw"]);
    let err = capped(
        &f,
        SpendCap {
            max_value: U256::MAX,
            deliver: U256::MAX,
            fee: Some(fee_now - U256::from(1u64)),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, PlanError::AboveCap(_)), "{err:?}");
}

#[test]
fn the_value_cap_scales_with_the_delivery_headroom_rounded_up() {
    // Never below the reviewed ceiling, scaled by deliver_cap/amount_out.
    let u = |x: u64| U256::from(x);
    assert_eq!(scaled_value_cap(u(101), u(100), u(200)), Some(u(202)));
    assert_eq!(scaled_value_cap(u(101), u(3), u(4)), Some(u(135)));
    assert_eq!(scaled_value_cap(u(101), u(100), u(100)), Some(u(101)));
    assert_eq!(scaled_value_cap(u(101), u(0), u(100)), Some(u(101)));
    assert_eq!(scaled_value_cap(U256::MAX, u(1), u(2)), None);
}

#[test]
fn a_line_holds_the_signed_totals_and_nothing_per_unit() {
    // Paid <= the signed value cap, delivered <= the signed delivery cap. A
    // dearer unit price within both totals runs.
    let u = |x: u64| U256::from(x);
    let cap = SpendCap {
        max_value: u(202),
        deliver: u(200),
        fee: None,
    };
    assert!(within_line(u(150), u(100), &cap));
    assert!(within_line(u(202), u(200), &cap));
    assert!(!within_line(u(203), u(100), &cap));
    assert!(!within_line(u(100), u(201), &cap));
}

/// A line signed at a delivery cap of 7.33e15 and a value cap of 7.49e15 (Relay's
/// fixed part ~1.56e14 then) meets a real need of 3.77e15 quoted at 4.24e15 with
/// Relay's part ~4.72e14. It pays about half the signed total, so the totals
/// rule runs it; the network fee is within twice the planning fee too.
#[test]
fn the_rc6_stop_with_todays_numbers_now_runs() {
    let cap = SpendCap {
        max_value: U256::from(7_490_000_000_000_000u128),
        deliver: U256::from(7_330_000_000_000_000u128),
        fee: Some(U256::from(2u128 * 187_000_000_000)),
    };
    let (value, delivered) = (
        U256::from(4_240_000_000_000_000u128),
        U256::from(3_770_000_000_000_000u128),
    );
    // A per-unit rule (Relay's part held at twice 1.56e14, the rest scaled per
    // unit) would allow only ~4.00e15 for this delivery.
    let relay_hold = U256::from(2u128 * 156_000_000_000_000);
    let allowed_per_unit = (cap.max_value - relay_hold) * delivered / cap.deliver + relay_hold;
    assert!(value > allowed_per_unit, "the old stop reproduces");
    assert!(within_line(value, delivered, &cap));
    assert!(U256::from(187_000_000_000u128) <= cap.fee.unwrap());
    // Never more than signed: one wei above the total still stops.
    assert!(!within_line(
        cap.max_value + U256::from(1u8),
        delivered,
        &cap
    ));
}

#[tokio::test]
async fn a_dearer_quote_within_the_signed_total_is_planned_and_above_it_is_refused() {
    // Through the planner: the same delivery at 1.5x the price fits a line
    // signed at twice the cost; above the signed total it stops as a cost
    // rise and the plan's ceiling is held at the total.
    let f = super::tests::fixture().await;
    let v = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Operator, None)
        .await
        .unwrap();
    let first_value = raw_of(&v["max_value_raw"]);
    let line = SpendCap {
        max_value: first_value * U256::from(2u8),
        deliver: raw_of(&v["deliver_cap_raw"]),
        fee: None,
    };
    f.set_relay_value(U256::from(10u128.pow(15)) * U256::from(3u8) / U256::from(2u8));
    let ok = capped(&f, line).await.unwrap();
    assert!(raw_of(&ok["max_value_raw"]) <= line.max_value);
    f.set_relay_value(line.max_value + U256::from(1u8));
    let err = capped(&f, line).await.unwrap_err();
    assert!(matches!(err, PlanError::AboveCap(_)), "{err:?}");
}

/// The line's delivery ceiling is the setup need at the ceiling the caller
/// priced, never a blanket doubling. A need that rises within it stays within
/// the line and is sent as the risen need; past it, the line stops it.
#[tokio::test]
async fn a_rise_in_the_setup_need_within_the_ceiling_stays_within_the_line() {
    let f = super::tests::fixture().await;
    let need = U256::from(10u128.pow(16));
    // Say a third of the need is priced at today's price: the ceiling adds
    // that third once.
    let ceiling = need + need / U256::from(3u8);
    let plan = |need: U256, ceiling: Option<U256>, cap: Option<SpendCap>| {
        prepare_capped_within(
            &f.ctx,
            &f.routes,
            "base",
            "hyperevm",
            Role::Operator,
            None,
            Some(need),
            ceiling,
            cap,
            None,
        )
    };
    let v = plan(need, Some(ceiling), None).await.unwrap();
    let amount_out = raw_of(&v["amount_out_raw"]);
    let deliver_cap = raw_of(&v["deliver_cap_raw"]);
    assert!(amount_out >= need, "the route covers the need");
    assert!(deliver_cap >= ceiling, "{deliver_cap} vs {ceiling}");
    assert!(
        deliver_cap < need * U256::from(2u8),
        "no blanket doubling: {deliver_cap}"
    );
    let line = SpendCap {
        max_value: crate::onboard::funding_plan::route_amount_cap(&v).unwrap(),
        deliver: deliver_cap,
        fee: None,
    };
    // The need rises within the ceiling: within the line, and the risen
    // need is what is sent.
    let risen = need + need / U256::from(5u8);
    let later = plan(risen, None, Some(line)).await.unwrap();
    assert_eq!(raw_of(&later["amount_out_raw"]), risen.max(amount_out));
    assert!(raw_of(&later["amount_out_raw"]) <= deliver_cap);
    // Past the ceiling: a cost rise, the line stops it.
    let err = plan(need * U256::from(2u8), None, Some(line))
        .await
        .unwrap_err();
    assert!(matches!(err, PlanError::NeedAboveCap(_)), "{err:?}");
}

#[tokio::test]
async fn a_fee_rise_is_never_reported_as_a_gas_shortage() {
    // The agent holds plenty, but the send's fresh fee is above the reviewed
    // budget. The refusal says fees rose and that no more gas is needed; it
    // never blames the agent's balance.
    let f = super::tests::fixture().await;
    let v = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Operator, None)
        .await
        .unwrap();
    let id: B256 = v["plan_id"].as_str().unwrap().parse().unwrap();
    f.set_base_gas_estimate(90_000);
    let err = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
        .await
        .unwrap_err();
    assert_eq!(err, FEE_ROSE_SINCE_REVIEW);
    assert!(err.contains("no more gas is needed"), "{err}");
    assert!(!err.contains("no longer covers"), "{err}");
    assert_eq!(f.base_send_count(), 0, "nothing was signed or sent");
    // The fee back within the budget: the same plan is sent.
    f.set_base_gas_estimate(0);
    send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
        .await
        .unwrap();
    assert_eq!(f.base_send_count(), 1);
}

#[tokio::test]
async fn a_real_gas_shortage_says_how_much_more_is_needed() {
    // The other half: the agent's balance no longer covers the amount, the fee
    // and its reserve, and the refusal names the shortage.
    let f = super::tests::fixture().await;
    let v = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Operator, None)
        .await
        .unwrap();
    let id: B256 = v["plan_id"].as_str().unwrap().parse().unwrap();
    f.set_base_payer_balance(U256::from(1u64));
    let err = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
        .await
        .unwrap_err();
    assert!(
        err.starts_with("The agent's gas on Base no longer covers this"),
        "{err}"
    );
    assert!(err.contains(" ETH more"), "{err}");
    assert_ne!(err, FEE_ROSE_SINCE_REVIEW);
    assert_eq!(f.base_send_count(), 0, "nothing was signed or sent");
}

/// Relay's quotes are a rate times the amount plus its own fee, so a tiny route
/// is mostly fee.
fn relay_quote(delivered: u128, fee: u128) -> U256 {
    // 37.03 micro-ETH per 0.001 HYPE, as quoted.
    U256::from(delivered * 37_030 / 1_000_000 + fee)
}

#[test]
fn a_smaller_delivery_of_a_tiny_route_stays_in_its_line() {
    // Planned at 0.001 HYPE with a 0.0011 ceiling; due at 0.0008. It pays less
    // than signed, so it runs, whatever Relay's fixed part does within the total.
    let fee = 11_524_346_519_086u128;
    let (planned, ceiling, due) = (10u128.pow(15), 11 * 10u128.pow(14), 8 * 10u128.pow(14));
    let cap = SpendCap {
        max_value: relay_quote(planned, fee) * U256::from(2u8),
        deliver: U256::from(ceiling),
        fee: None,
    };
    assert!(within_line(relay_quote(due, fee), U256::from(due), &cap));
    assert!(within_line(
        relay_quote(due, 3 * fee),
        U256::from(due),
        &cap
    ));
    assert!(!within_line(
        cap.max_value + U256::from(1u8),
        U256::from(due),
        &cap
    ));
}

#[tokio::test]
async fn relays_fee_tripling_within_the_signed_total_keeps_the_route_in_the_line() {
    let f = super::tests::fixture().await;
    let fee = U256::from(4 * 10u128.pow(14));
    f.set_relay_fee(Some(fee));
    let v = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Operator, None)
        .await
        .unwrap();
    let line = SpendCap {
        max_value: raw_of(&v["max_value_raw"]) * U256::from(2u8),
        deliver: raw_of(&v["deliver_cap_raw"]),
        fee: None,
    };
    f.set_relay_fee(Some(fee * U256::from(3u8)));
    f.set_relay_value(U256::from(18 * 10u128.pow(14)));
    capped(&f, line).await.unwrap();
    f.set_relay_value(line.max_value + U256::from(1u8));
    assert!(matches!(
        capped(&f, line).await,
        Err(PlanError::AboveCap(_))
    ));
}

/// The add-network plan's gas-route line and the route run under it are sized
/// from one figure, the destination's stated setup need: the plan signs it at
/// the ceiling (`price_for_plan`), the run sends it at its own price. The need
/// is the agent's reserve there (never under the fixed starting amount) plus
/// the setup's own gas, less what the agent already holds there.
mod one_figure {
    use super::*;
    use crate::onboard::funding_plan as fp;

    const STARTING: u128 = 500_000_000_000_000;
    const SETUP_GAS: u128 = 3_300_000;
    const HELD: u128 = 100_000_000_000_000;

    fn reserve(price: u128) -> u128 {
        (crate::setup::ACTION_GAS_UNITS * crate::setup::OPERATOR_ACTION_RESERVE * price)
            .max(STARTING)
    }
    /// The setup need at `price`, and at the ceiling (twice the price).
    fn need(price: u128) -> (U256, U256) {
        (
            U256::from(reserve(price) + SETUP_GAS * price - HELD),
            U256::from(reserve(price * 2) + SETUP_GAS * price * 2 - HELD),
        )
    }
    /// Relay's value for delivering `amount`: the amount plus a 1% fee.
    fn quote(f: &super::super::tests::Fixture, amount: U256) {
        f.set_relay_value(amount + amount / U256::from(100u8));
    }

    /// The plan's line, built as `funding_plan_lines` builds it.
    async fn line_at(f: &super::super::tests::Fixture, price: u128) -> (fp::Line, SpendCap, Value) {
        f.set_dest_price(price);
        let (n, ceiling) = need(price);
        quote(f, n);
        let (plan, short) = price_for_plan(
            &f.ctx,
            &f.routes,
            "base",
            "hyperevm",
            Some(n),
            Some(ceiling),
            None,
        )
        .await
        .unwrap();
        assert!(short.is_none(), "{short:?}");
        let fresh = fp::fresh_from_gas_route(&plan).unwrap();
        let (amount_cap, fee_cap) = fp::route_line_caps(&plan).unwrap();
        let line = fp::Line {
            id: "gas_route:hyperevm".into(),
            kind: fp::Kind::GasRoute,
            chain: "hyperevm".into(),
            chain_id: 999,
            from_chain: "base".into(),
            recipient: Some(fresh.recipient),
            endpoint: None,
            safe_address: None,
            amount_cap,
            deliver_cap: fresh.deliver_cap,
            fee_cap,
            reserve_kept: fresh.reserve_kept,
            gas_ceiling: None,
            relay_fee_cap: None,
            top_up: None,
        };
        let cap = SpendCap {
            max_value: line.amount_cap,
            deliver: line.deliver_cap.unwrap_or(U256::ZERO),
            fee: Some(line.fee_cap),
        };
        (line, cap, plan)
    }

    /// The run under the approved line, as `run_funding_plan` makes it: the
    /// need at the run's price, no ceiling, held at the line.
    async fn run_at(
        f: &super::super::tests::Fixture,
        price: u128,
        cap: SpendCap,
    ) -> std::result::Result<Value, PlanError> {
        f.set_dest_price(price);
        let (n, _) = need(price);
        quote(f, n);
        prepare_capped_within(
            &f.ctx,
            &f.routes,
            "base",
            "hyperevm",
            Role::Operator,
            None,
            Some(n),
            None,
            Some(cap),
            None,
        )
        .await
    }

    async fn agrees_at(price: u128) {
        let f = super::super::tests::fixture().await;
        f.set_base_payer_balance(U256::from(10u128.pow(19)));
        let (line, cap, plan) = line_at(&f, price).await;
        let (n, ceiling) = need(price);
        // The plan shows and signs the setup's real need, with headroom.
        assert_eq!(raw_of(&plan["amount_out_raw"]), n);
        assert!(cap.deliver >= ceiling, "{} vs {ceiling}", cap.deliver);
        assert!(line.amount_cap >= raw_of(&plan["consent"]["max_value_raw"]) * U256::from(2u8));
        // The run plans the same figure and stays inside the line.
        let run = run_at(&f, price, cap).await.unwrap();
        assert_eq!(raw_of(&run["amount_out_raw"]), n);
        fp::authorize(&line, &fp::fresh_from_gas_route(&run).unwrap()).unwrap();
    }

    #[tokio::test]
    async fn cheap_destination_gas_line_and_route_agree_and_nothing_pauses() {
        // The fixed starting amount outweighs the priced part.
        let price = 100_000_000; // 0.1 gwei
        assert_eq!(reserve(price), STARTING);
        agrees_at(price).await;
    }

    #[tokio::test]
    async fn expensive_destination_gas_line_and_route_still_agree() {
        let price = 50_000_000_000; // 50 gwei
        assert!(reserve(price) > STARTING);
        agrees_at(price).await;
    }

    #[tokio::test]
    async fn a_real_price_rise_after_approval_waits_without_asking_relay() {
        let f = super::super::tests::fixture().await;
        f.set_base_payer_balance(U256::from(10u128.pow(19)));
        // Approved at 0.1 gwei, run at 1 gwei: the need is past the line's
        // headroom.
        let (_, cap, _) = line_at(&f, 106_448_230).await;
        let before = plans(&f);
        let err = run_at(&f, 1_000_000_014, cap).await.unwrap_err();
        let PlanError::NeedAboveCap(why) = err else {
            panic!("{err:?}");
        };
        assert!(why.contains("above the plan you approved"), "{why}");
        assert_eq!(plans(&f), before, "nothing was planned");
    }
}

/// Between approval and send the gas price, the gas a deposit needs and Base's data fee all move a
/// little. Within what was approved the send goes on; past it nothing goes out. The reviewed
/// budget is 40,000 gas at twice the price, plus twice the data fee: 0.0001 ETH.
#[tokio::test]
async fn a_small_fee_rise_is_sent_and_one_past_the_approval_is_not() {
    use super::tests::BASE_PRICE;
    const DATA: u128 = 10_000_000_000_000;
    let rose = "Network fees rose since the review";
    for (price, gas, data, refused) in [
        (BASE_PRICE + 1, 40_000, DATA, None),
        (BASE_PRICE, 40_012, DATA, None),
        (BASE_PRICE, 40_000, DATA + DATA / 2, None),
        (BASE_PRICE * 2, 40_000, DATA, None),
        (BASE_PRICE * 2 + 1, 40_000, DATA, Some(rose)),
        (BASE_PRICE, 40_000, DATA * 7, Some(FEE_ROSE_SINCE_REVIEW)),
    ] {
        let why = format!("{price} {gas} {data}");
        let f = super::tests::fixture().await;
        f.set_base_data_fee(DATA);
        let v = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Operator, None)
            .await
            .unwrap();
        assert_eq!(v["consent"]["fee_cap_raw"], "100000000000000", "{v}");
        let id: B256 = v["plan_id"].as_str().unwrap().parse().unwrap();
        f.set_base_price(price);
        f.set_base_gas_estimate(gas);
        f.set_base_data_fee(data);
        let sent = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true).await;
        match refused {
            None => assert!(sent.is_ok(), "{why}: {sent:?}"),
            Some(words) => assert!(sent.unwrap_err().starts_with(words), "{why}"),
        }
        assert_eq!(f.base_send_count(), usize::from(refused.is_none()), "{why}");
    }
}

/// Under a spending plan the approved line's own fee ceiling still decides, also when the gas
/// price is within the route's reviewed one.
#[tokio::test]
async fn a_fee_rise_past_the_approved_line_is_not_sent() {
    use super::tests::BASE_PRICE;
    let f = super::tests::fixture().await;
    let line = SpendCap {
        max_value: U256::MAX,
        deliver: U256::MAX,
        fee: Some(U256::from(40_000 * BASE_PRICE * 5 / 4)),
    };
    let v = prepare_capped_within(
        &f.ctx,
        &f.routes,
        "base",
        "hyperevm",
        Role::Operator,
        None,
        None,
        None,
        Some(line),
        None,
    )
    .await
    .unwrap();
    let id: B256 = v["plan_id"].as_str().unwrap().parse().unwrap();
    f.set_base_price(BASE_PRICE * 3 / 2);
    let go = || send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true);
    assert_eq!(go().await.unwrap_err(), FEE_ABOVE_PLAN);
    assert_eq!(f.base_send_count(), 0);
    f.set_base_price(BASE_PRICE * 6 / 5);
    go().await.unwrap();
    assert_eq!(f.base_send_count(), 1);
}
