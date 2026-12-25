use super::*;
use crate::gas_route::{self, tests::fixture};
use crate::onboard::funding_plan::{self as fp, Kind, Line, LineState, Record};
use alloy::primitives::{Address, U256};

fn plan_with(state: LineState, operator: Address) -> Value {
    let line = Line {
        id: "gas_route:hyperevm".into(),
        kind: Kind::GasRoute,
        chain: "hyperevm".into(),
        chain_id: 999,
        from_chain: "base".into(),
        recipient: Some(operator),
        endpoint: None,
        safe_address: Some(Address::repeat_byte(8)),
        amount_cap: U256::MAX,
        deliver_cap: Some(U256::MAX),
        fee_cap: U256::MAX,
        reserve_kept: U256::ZERO,
        gas_ceiling: None,
        relay_fee_cap: None,
        top_up: None,
    };
    let now = chrono::Utc::now().timestamp();
    let mut record = Record::new(fp::Terms::new(operator, vec![line], now)).unwrap();
    record.mark("gas_route:hyperevm", state);
    fp::public(&record, now)
}

fn state_of(plan: &Value) -> Value {
    let networks = plan["networks"].as_array().unwrap();
    let lines = networks.iter().flat_map(|n| n["lines"].as_array().unwrap());
    lines.map(|l| l["state"].clone()).next().unwrap()
}

#[tokio::test]
async fn the_line_says_what_relay_said_and_only_while_it_holds() {
    let f = fixture().await;
    let operator = f.ctx.operator.unwrap();
    let v = gas_route::prepare(
        &f.ctx,
        &f.routes,
        "base",
        "hyperevm",
        gas_route::Role::Operator,
        None,
    )
    .await
    .unwrap();
    let id: B256 = v["plan_id"].as_str().unwrap().parse().unwrap();
    gas_route::send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
        .await
        .unwrap();
    let attempted = LineState::Attempted {
        reference: id.to_string(),
        at: 1,
    };
    let failed = LineState::Failed {
        reference: id.to_string(),
        at: 1,
        why: "any words".into(),
        fees_paid: true,
        refund_check: true,
    };
    let shown = |state: &LineState| {
        let mut plan = plan_with(state.clone(), operator);
        note(&f.ctx, &mut plan);
        state_of(&plan)
    };
    let look = || gas_route::status(&f.ctx, Some(&f.routes), id);
    let plain = |state: &LineState| serde_json::to_value(state).unwrap();

    // No plan stays no plan.
    let mut none = Value::Null;
    note(&f.ctx, &mut none);
    assert!(none.is_null());

    // Under way: nothing added, and nothing for a line Orbit sent no gas for.
    f.set_relay_status("waiting", Some(true));
    look().await.unwrap();
    assert_eq!(shown(&attempted), plain(&attempted));
    assert_eq!(shown(&LineState::Waiting), plain(&LineState::Waiting));

    f.set_relay_status("failure", Some(true));
    look().await.unwrap();
    assert_eq!(shown(&attempted)["may_still_arrive"], true);
    assert_eq!(shown(&failed), plain(&failed), "not for good");

    // On its way again.
    f.set_relay_status("pending", Some(true));
    look().await.unwrap();
    assert_eq!(shown(&attempted), plain(&attempted));

    // The hour is over.
    f.set_relay_status("failure", Some(true));
    look().await.unwrap();
    let hour_ago = chrono::Utc::now().timestamp() - gas_route::FAILED_WAIT_SECONDS;
    f.ctx
        .indexer
        .lock()
        .unwrap()
        .set_flag(&gas_route::failed_key(id), &hour_ago.to_string())
        .unwrap();
    assert_eq!(shown(&attempted), plain(&attempted));
    assert_eq!(shown(&failed), plain(&failed));

    // Neither delivered nor refunded.
    f.set_relay_refund_reason("AMOUNT_TOO_LOW_TO_REFUND");
    look().await.unwrap();
    let state = shown(&failed);
    assert_eq!(state["failed_for_good"], true, "{state}");
    assert_eq!(state["refund_check"], true, "{state}");
    assert_eq!(shown(&attempted), plain(&attempted));
}

/// Every answer the page or the agent gets carries the fields.
#[test]
fn all_three_answers_are_noted() {
    const TOOLS: &str = include_str!("funding_plan_tools.rs");
    for name in [
        "fn get_funding_plan_existing(",
        "async fn get_funding_plan(",
        "async fn run_funding_plan(",
    ] {
        let body = &TOOLS[TOOLS.find(name).expect(name)..];
        let end = body.find("CallToolResult::success").expect(name);
        assert!(
            body[..end].contains("super::plan_relay_word::note(&self.pipeline(), &mut value);"),
            "{name}"
        );
    }
}
