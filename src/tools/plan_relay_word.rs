//! What Relay says about a spending-plan line's gas transfer, as fields beside the line's state, so
//! the owner page needn't read sentences. Worked out for each answer and never saved: an Orbit
//! version that doesn't know a field couldn't read a plan saved with it, and "may still arrive"
//! ends as soon as Relay says anything else.
use alloy::primitives::B256;
use serde_json::{Value, json};

use crate::gas_route::by_hand::{self, Hold};
use crate::pipeline::PipelineCtx;

/// Adds to `networks[].lines[].state` of a plan answer, only when true:
/// - `may_still_arrive`, on an `attempted` line: Relay called the transfer failed, can still
///   deliver or refund it, and Orbit still waits for it;
/// - `failed_for_good`, on a `failed` line: Relay could neither deliver nor refund it.
///
/// And per network whose gas the person sends themselves (`gas_route::by_hand`): `by_hand` on the
/// network, `may_still_arrive` beside it while an earlier transfer can still arrive, and `ended`
/// as the state of its gas line, except in the plan that hands it back to Orbit. When that can't
/// be read, only `by_hand_unread`: gas may be on its way, so nobody is asked to send any.
pub(super) fn note(ctx: &PipelineCtx, plan: &mut Value) {
    // `get_mut`: there may be no plan (`null`), which stays that.
    let Some(networks) = plan.get_mut("networks").and_then(Value::as_array_mut) else {
        return;
    };
    for line in networks
        .iter_mut()
        .filter_map(|n| n.get_mut("lines").and_then(Value::as_array_mut))
        .flatten()
    {
        let Some(state) = line.get_mut("state") else {
            continue;
        };
        let Some(id) = state["reference"]
            .as_str()
            .and_then(|r| r.parse::<B256>().ok())
            .filter(|id| crate::gas_route::is_route(ctx, *id))
        else {
            continue;
        };
        let field = match state["state"].as_str() {
            Some("attempted") if crate::gas_route::may_still_arrive(ctx, id) => "may_still_arrive",
            Some("failed") if crate::gas_route::failed_for_good(ctx, id) => "failed_for_good",
            _ => continue,
        };
        state[field] = json!(true);
    }
    for (chain, hold) in by_hand::networks(ctx) {
        note_by_hand(ctx, plan, &chain, hold);
    }
}

fn note_by_hand(ctx: &PipelineCtx, plan: &mut Value, chain: &str, hold: Hold) {
    let digest = plan["digest"].as_str().and_then(|d| d.parse::<B256>().ok());
    let hands_back = matches!(hold, Hold::Held { handed_back: Some(d) } if Some(d) == digest);
    let late = by_hand::earlier_may_still_arrive(ctx, chain);
    let Some(networks) = plan.get_mut("networks").and_then(Value::as_array_mut) else {
        return;
    };
    // A plan without a line there still says so, or the page would lose the way back.
    if !networks.iter().any(|n| n["chain"] == chain) {
        networks.push(
            json!({"chain": chain, "name": crate::kit_chain::display_name(chain),
            "lines": [], "reserve": null}),
        );
    }
    let Some(network) = networks.iter_mut().find(|n| n["chain"] == chain) else {
        return;
    };
    if hold == Hold::Damaged {
        network["by_hand_unread"] = json!(true);
        return;
    }
    network["by_hand"] = json!(true);
    if late {
        network["may_still_arrive"] = json!(true);
    }
    for line in network["lines"].as_array_mut().into_iter().flatten() {
        if line["kind"] != "gas_route" || line["state"]["state"] == "sent" || hands_back {
            continue;
        }
        line["state"]["state"] = json!("ended");
        if late {
            line["state"]["may_still_arrive"] = json!(true);
        }
    }
}

#[cfg(test)]
#[path = "plan_relay_word_tests.rs"]
mod plan_relay_word_tests;
