//! A failed simulation's `in_words` says why it failed, in Orbit's own plain words, never in
//! a contract's.
//!
//! A contract's revert string is chosen by its author, so it never reaches user-facing words.
//! The user line is, in order:
//! - the plain-words refusal the pipeline already wrote (`policy.refusal.status_for_the_user`),
//!   Orbit's words or a curator-signed package's declared reason;
//! - for a swap that reverted: "The trade failed when tried: <category>.", where the category
//!   is read from the revert's shape, "the exchange it was routed through refused it" when
//!   the traced failing frame is neither token, otherwise "the token contract refused it".
//!
//! The contract's own `Error(string)` goes to the agent only, as `error.details.revert_reason`,
//! and only when it passes [`crate::owner_text::safe_clause`] (a one-word `Tag: ` prefix such
//! as `ERC20: ` dropped first).

use super::Restatement;
use crate::writes::build::CallSpec;
use crate::writes::simulate::SimulationResult;

fn revert_bytes(sim: &SimulationResult) -> Option<Vec<u8>> {
    let err = sim.error.as_ref()?;
    alloy::primitives::hex::decode(err.raw.trim_start_matches("0x")).ok()
}

/// The contract's `Error(string)` reason as one safe clause, or `None`.
fn revert_reason(sim: &SimulationResult) -> Option<String> {
    let bytes = revert_bytes(sim)?;
    let reason = <alloy::sol_types::Revert as alloy::sol_types::SolError>::abi_decode(&bytes)
        .ok()?
        .reason;
    let reason = reason.trim();
    // `Tag: rest` where the tag is one word: the rest is the reason.
    let reason = match reason.split_once(": ") {
        Some((tag, rest)) if !tag.is_empty() && !tag.contains(char::is_whitespace) => rest,
        _ => reason,
    };
    crate::owner_text::safe_clause(reason)
}

/// Agent-facing: record the contract's own reason in
/// `error.details.revert_reason` when it is a safe clause. Never in
/// user-facing words.
pub(crate) fn annotate_revert_reason(sim: &mut SimulationResult) {
    if sim.success {
        return;
    }
    let Some(reason) = revert_reason(sim) else {
        return;
    };
    let Some(err) = sim.error.as_mut() else {
        return;
    };
    match err.details.as_mut() {
        Some(serde_json::Value::Object(det)) => {
            det.insert("revert_reason".into(), serde_json::json!(reason));
        }
        Some(_) => {}
        None => err.details = Some(serde_json::json!({ "revert_reason": reason })),
    }
}

/// The user's reason line for a failed simulation, or `None`.
pub(crate) fn failure_reason(sim: &SimulationResult, call: &CallSpec) -> Option<String> {
    if sim.success {
        return None;
    }
    if let Some(words) = sim
        .policy
        .as_ref()
        .and_then(|p| p.pointer("/refusal/status_for_the_user"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        return Some(words.trim().to_string());
    }
    if !matches!(call, CallSpec::Swap { .. }) || sim.error.is_none() {
        return None;
    }
    let is_panic = revert_bytes(sim).is_some_and(|b| {
        <alloy::sol_types::Panic as alloy::sol_types::SolError>::abi_decode(&b).is_ok()
    });
    let category = if is_panic {
        "a contract stopped on an internal check"
    } else if refused_by_the_exchange(sim, call) {
        // The frame that refused is the exchange the swap was routed
        // through, not either token.
        "the exchange it was routed through refused it"
    } else {
        "the token contract refused it"
    };
    Some(format!("The trade failed when tried: {category}."))
}

/// The traced failing frame is a contract other than the swap's two
/// tokens (the exchange router). `false` when nothing was traced.
fn refused_by_the_exchange(sim: &SimulationResult, call: &CallSpec) -> bool {
    let CallSpec::Swap {
        order: Some(order), ..
    } = call
    else {
        return false;
    };
    let Some(to) = sim
        .error
        .as_ref()
        .and_then(|e| e.details.as_ref())
        .and_then(|d| d.pointer("/failing_frame/to"))
        .and_then(|v| v.as_str())
        .and_then(|a| a.parse::<alloy::primitives::Address>().ok())
    else {
        return false;
    };
    let token = |t: &str| t.parse::<alloy::primitives::Address>().ok();
    token(&order.input_token) != Some(to) && token(&order.output_token) != Some(to)
}

/// `r` with the reason line after the verdict, when the simulation failed
/// and there is one.
pub(crate) fn with_failure_reason(
    mut r: Restatement,
    sim: &SimulationResult,
    call: &CallSpec,
) -> Restatement {
    let Some(reason) = failure_reason(sim, call) else {
        return r;
    };
    let rest = r
        .in_words
        .strip_prefix(r.verdict.as_str())
        .unwrap_or_default()
        .to_string();
    r.in_words = format!("{}\n{reason}{rest}", r.verdict);
    r
}

#[cfg(test)]
#[path = "in_words_reason_tests.rs"]
mod tests;
