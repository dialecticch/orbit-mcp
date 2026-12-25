//! What a refusal for an expired simulation carries: a new simulation of the same call.
//!
//! The refusal stays as it is, and nothing is sent. The new simulation is a normal
//! `simulate_action`, so every check runs, and it says what changed since the one that expired.
//! Only a send with its own receipt, asked for again, goes out.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use rmcp::handler::server::wrapper::Parameters;
use serde_json::{Value, json};

use super::call_deadline::CallDeadline;
use super::write_tools::SimulateActionArgs;
use crate::pipeline::ExpiredCall;
use crate::writes::{CallSpec, RunOn};

/// How long an earlier result is kept for the comparison.
const KEPT_S: i64 = 3_600;
/// The parts of an answer that are compared.
/// `expected` is the position's value after the call: for a loan, the debt.
const COMPARED: [&str; 7] = [
    "in_words",
    "ready_to_execute",
    "expected",
    "balance_diffs",
    "gas_estimate",
    "gas_budget",
    "error",
];
/// The parts of the policy's answer that are compared: the verdict and its reason.
const VERDICT: [&str; 6] = [
    "verdict",
    "rule",
    "explanation",
    "remediation",
    "mode",
    "reason",
];

pub(crate) const NEW_QUOTE: &str = "The swap's quote has expired too, so there is no new simulation. Get a new quote with get_swap_quote, then simulate it.";
const READY: &str = "Nothing was sent. This is a new simulation of the same call. Read what changed. If it is still what you want, call execute_action again with this sim_receipt within its valid_for_s.";
/// The refusal's next step when the new simulation is beside it: no second one is needed.
const NEXT: &str = "Nothing was sent. The new simulation of the same call is in fresh_simulation. Follow its what_to_do; don't simulate again.";
const NEXT_QUOTE: &str =
    "Nothing was sent. The swap's quote has expired too: follow new_quote_needed.";
const NOT_READY: &str =
    "Nothing was sent. This is a new simulation of the same call, and it wouldn't go through now.";
const NOTHING_CHANGED: &str = "Nothing changed since the simulation that expired.";
const FEE_UNKNOWN: &str = "Everything else is as in the simulation that expired, but Orbit has no fee for either, so it can't say whether the fee changed.";
const UNKNOWN: &str = "Orbit no longer has the result that expired, so it can't say what changed. Read this one in full.";

fn earlier() -> &'static Mutex<HashMap<String, (i64, Value)>> {
    static EARLIER: OnceLock<Mutex<HashMap<String, (i64, Value)>>> = OnceLock::new();
    EARLIER.get_or_init(Default::default)
}

/// Keeps what a simulation said, by its receipt, to compare a later one with. In memory only.
pub(crate) fn remember(receipt: &str, answer: &Value, now: i64) {
    let mut kept: serde_json::Map<String, Value> = COMPARED
        .iter()
        .filter_map(|k| Some(((*k).to_string(), answer.get(*k)?.clone())))
        .collect();
    kept.insert("warnings".into(), warnings(answer));
    kept.insert("policy_verdict".into(), verdict(answer));
    let mut map = earlier()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.retain(|_, (at, _)| (0..=KEPT_S).contains(&(now - *at)));
    map.insert(receipt.to_string(), (now, Value::Object(kept)));
}

fn recall(receipt: &str) -> Option<Value> {
    earlier()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(receipt)
        .map(|(_, v)| v.clone())
}

fn warnings(answer: &Value) -> Value {
    answer
        .pointer("/policy/warnings")
        .cloned()
        .unwrap_or(Value::Null)
}

fn verdict(answer: &Value) -> Value {
    let policy = &answer["policy"];
    VERDICT
        .iter()
        .filter_map(|k| Some(((*k).to_string(), policy.get(*k)?.clone())))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// Every compared part that differs, or that only one of the two has, with both values.
fn changed(before: &Value, now: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = COMPARED
        .iter()
        .filter(|k| before.get(**k) != now.get(**k))
        .map(|k| json!({"what": k, "before": before.get(*k), "now": now.get(*k)}))
        .collect();
    for (what, is) in [
        ("warnings", warnings(now)),
        ("policy_verdict", verdict(now)),
    ] {
        let was = &before[what];
        if *was != is {
            out.push(json!({"what": what, "before": was, "now": is}));
        }
    }
    out
}

/// The new simulation as the refusal shows it.
fn shown(before: Option<&Value>, mut now: Value) -> Value {
    let changes = before.map(|b| changed(b, &now));
    let fee_known = now.get("gas_estimate").is_some_and(|g| !g.is_null());
    if !now.is_object() {
        now = json!({"answer": now});
    }
    now["what_to_do"] = if now["ready_to_execute"] == true {
        READY.into()
    } else {
        NOT_READY.into()
    };
    match changes {
        None => now["changed_note"] = UNKNOWN.into(),
        Some(c) if c.is_empty() => {
            now["changed_note"] = if fee_known {
                NOTHING_CHANGED
            } else {
                FEE_UNKNOWN
            }
            .into();
        }
        Some(c) => now["changed"] = c.into(),
    }
    now
}

/// Adds the new simulation to the refusal. Its message and code stay as they are; the next step
/// points to what was added.
pub(crate) fn add_to(err: &mut rmcp::ErrorData, fresh: Option<(&'static str, Value)>) {
    if let (Some((field, value)), Some(Value::Object(data))) = (fresh, err.data.as_mut()) {
        let next = if field == "fresh_simulation" {
            NEXT
        } else {
            NEXT_QUOTE
        };
        data.insert(field.into(), value);
        data.insert("next".into(), next.into());
    }
}

impl super::Service {
    /// A new simulation for a call whose own one has expired. `None` when the receipt isn't one for
    /// exactly this call, or the simulation doesn't finish in the time the call has left: the
    /// refusal then stands alone.
    pub(crate) async fn fresh_simulation(
        &self,
        machine: &str,
        call: &CallSpec,
        settled: &CallSpec,
        receipt: &str,
        run_on: RunOn,
        deadline: &CallDeadline,
    ) -> Option<(&'static str, Value)> {
        let before = recall(receipt);
        let work = async {
            let from = self.signer_state().operator_address?;
            let ctx = self.pipeline();
            match crate::pipeline::expired_call(&ctx, machine, settled, receipt, from, run_on).await
            {
                ExpiredCall::Other => return None,
                ExpiredCall::NewQuote => return Some(("new_quote_needed", NEW_QUOTE.into())),
                ExpiredCall::Same => {}
            }
            let answer = self
                .simulate_action(Parameters(SimulateActionArgs {
                    machine: Some(machine.to_string()),
                    target: Some(run_on),
                    call: call.clone(),
                    backend: None,
                    from: None,
                }))
                .await
                .ok()?;
            let text = &answer.content.first()?.as_text()?.text;
            let now: Value = serde_json::from_str(text).ok()?;
            // The quote ran out while this worked: the simulation used another one.
            if now.pointer("/policy/requote").is_some_and(|r| !r.is_null()) {
                return Some(("new_quote_needed", NEW_QUOTE.into()));
            }
            Some(("fresh_simulation", shown(before.as_ref(), now)))
        };
        tokio::time::timeout(deadline.remaining(), crate::heap_future::on_heap(|| work))
            .await
            .ok()
            .flatten()
    }
}

#[cfg(test)]
#[path = "fresh_simulation_tests.rs"]
mod tests;
