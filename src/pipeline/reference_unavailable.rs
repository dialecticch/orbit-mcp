//! What an action does when Orbit's own reference connections could not
//! double-check the facts.
//!
//! A reference that is slow, rate-limited, missing, stale or answers unusably never
//! holds an action back: it is decided on the network connection's own answers, and
//! the result and audit row say the facts were not double-checked. A difference
//! between the connection and a reference at the same block (`facts.reference`)
//! still refuses everything.

use crate::{
    error::{Error, Result},
    onboard::reference_rpc::{FactsRefusal, VerifiedFacts},
    policy::engine::PolicyDraft,
};
use alloy::primitives::Address;

pub(crate) use crate::writes::simulate::{
    REFERENCE_UNAVAILABLE_REMEDY as REMEDY, REFERENCE_UNAVAILABLE_RULE as RULE,
};

/// The rule a difference refuses with.
pub(crate) const MISMATCH_RULE: &str = "facts.reference";

/// What was not double-checked. Alone on a result that is refused or needs
/// review: there the result's own `next` says what to do.
pub(crate) const UNCONFIRMED_FACT: &str = "Orbit's own check connections didn't answer, so the \
     balances and settings behind this result come only from your network connection and \
     weren't double-checked against a second source.";

/// Shown on a result that is going ahead on facts that were not double-checked:
/// [`UNCONFIRMED_FACT`], that it can still be sent, and what to do for a
/// double-check. Sending runs the whole check again (`execution_policy`).
pub(crate) const UNCONFIRMED_NOTE: &str = "Orbit's own check connections didn't answer, so the \
     balances and settings behind this result come only from your network connection and \
     weren't double-checked against a second source. You can still send it: Orbit checks \
     everything again when you do. To have it double-checked first, try again in a few minutes.";

/// `next` when the references could not be reached. `in_words` reads it.
pub(crate) const UNAVAILABLE_NEXT: &str = "Orbit couldn't reach this network just now. Try \
     again shortly; Orbit checks again before anything is sent.";

/// `next` when the connection and a reference differ. `in_words` reads it.
pub(crate) const MISMATCH_NEXT: &str = "Orbit couldn't confirm what your network connection \
     reports; see `policy.remediation`. Orbit checks again before anything is sent.";

/// The confirmed facts, or the configured connection's own answers with why
/// they are unconfirmed. A difference refuses (`facts.reference`).
pub(crate) fn confirmed_or_unconfirmed(
    checked: std::result::Result<VerifiedFacts, FactsRefusal>,
) -> Result<(VerifiedFacts, Option<String>)> {
    match checked {
        Ok(facts) => Ok((facts, None)),
        Err(FactsRefusal::Unavailable { why, configured }) => Ok((*configured, Some(why))),
        Err(FactsRefusal::Refused(why) | FactsRefusal::Contradicted { why, .. }) => {
            Err(super::facts_refusal(why))
        }
    }
}

/// The simulation's operating mode must be the mode at the facts block. A mode
/// the simulation could not read is a reference that could not answer, not a
/// difference.
pub(crate) fn mode_agrees(facts: &VerifiedFacts, module: Address, sim_mode: &str) -> Result<()> {
    if sim_mode == "UNKNOWN" {
        return Err(Error::PolicyDenied {
            rule: RULE.into(),
            explanation: "Orbit could not confirm what it read about your Safe for this action: \
                          Orbit's reference connection did not say the module's operating mode"
                .into(),
            remediation: Some(REMEDY.into()),
        });
    }
    match facts.operating_mode(module) {
        Some(confirmed) if confirmed == sim_mode => Ok(()),
        _ => Err(Error::PolicyDenied {
            rule: MISMATCH_RULE.into(),
            explanation: "Orbit could not confirm what it read about your Safe for this action: \
                          the module's operating mode could not be confirmed"
                .into(),
            remediation: Some(
                "Nothing was done. Try again in a moment; if it keeps happening, use a network \
                 connection from a provider you trust."
                    .into(),
            ),
        }),
    }
}

/// Records that a policy decision was made on facts no reference could
/// double-check. `unconfirmed`: why they could not confirm (`None`: they did,
/// nothing changes). The decision itself stands.
pub(crate) fn apply(draft: &mut PolicyDraft, unconfirmed: Option<&str>) {
    let Some(why) = unconfirmed else {
        return;
    };
    // "You can still send it" only where the result goes ahead: a refused or
    // needs-review result's own `next` says what to do.
    let note = if matches!(draft.verdict, crate::policy::engine::Verdict::Allow) {
        UNCONFIRMED_NOTE
    } else {
        UNCONFIRMED_FACT
    };
    draft.facts_unconfirmed = Some(note.to_string());
    draft.rules_evaluated.push(RULE.to_string());
    draft
        .warnings
        .push(format!("{note} Why they didn't answer: {why}"));
}

/// The readiness `next` for a refusal by the reference check, if it is one.
pub(crate) fn deny_next(policy: &serde_json::Value) -> Option<&'static str> {
    match policy.get("rule").and_then(serde_json::Value::as_str)? {
        RULE => Some(UNAVAILABLE_NEXT),
        MISMATCH_RULE => Some(MISMATCH_NEXT),
        rule if is_read_miss_rule(rule) => Some(READ_MISS_NEXT),
        _ => None,
    }
}

/// `next` when a reading the limits check needs didn't come back. Not the
/// user's limits; trying again usually works. `in_words` reads it.
pub(crate) const READ_MISS_NEXT: &str = "Orbit couldn't check this against your limits right \
     now because a reading didn't come back. Try again in a minute; Orbit checks your limits \
     again before anything is sent.";

/// The refusal rules that mean "a reading didn't come back", not "the limits say
/// no". Retrying can change the answer.
pub(crate) fn is_read_miss_rule(rule: &str) -> bool {
    use crate::pipeline::core_perp::Gap;
    rule == CORE_READ_RULE
        || [Gap::QuoteUnpriced, Gap::Unreadable, Gap::Settling]
            .iter()
            .any(|g| rule == format!("core_quote.{}", g.code()))
}

/// The rule for a HyperCore precompile read that every endpoint failed
/// node-side, twice. A read miss: `check_unavailable`, retryable.
pub(crate) const CORE_READ_RULE: &str = "core_read.unavailable";

/// The user-facing sentence for [`CORE_READ_RULE`].
pub(crate) const CORE_READ_SENTENCE: &str = "Nothing was sent. The network connection couldn't \
     read Hyperliquid's market data just now; try again in a minute.";

/// What to do about [`CORE_READ_RULE`]; names the health probe because an
/// out-of-gas that never clears points at the provider.
pub(crate) const CORE_READ_REMEDY: &str = "Try again in a minute. If this keeps happening, \
     health_check's core_precompile_probe shows which connection can't read Hyperliquid data.";

/// A pinned HyperCore read that failed only node-side on both passes refuses as a
/// read miss (`check_unavailable`, retry). `None` for any other failure, which
/// keeps its own refusal. The attempt list (URLs redacted) goes to the log.
pub(crate) fn core_read_refusal(e: &crate::reads::pinned_call::PinnedReadError) -> Option<Error> {
    if !e.node_side {
        return None;
    }
    let denial = core_read_denial(&e.to_string());
    Some(Error::PolicyDenied {
        rule: denial.rule,
        explanation: denial.explanation,
        remediation: denial.remediation,
    })
}

/// The same refusal as a global-cap denial, for reads the limits check makes
/// itself. `detail` (URLs redacted) goes to the log only.
pub(crate) fn core_read_denial(detail: &str) -> crate::policy::global_eval::Denial {
    tracing::warn!(
        detail = %crate::redact::no_urls(detail),
        "HyperCore read unavailable on every endpoint; refused as retryable. If this keeps \
         happening, health_check's core_precompile_probe shows which connection can't read \
         Hyperliquid data."
    );
    crate::policy::global_eval::Denial {
        rule: CORE_READ_RULE.into(),
        explanation: CORE_READ_SENTENCE.into(),
        remediation: Some(CORE_READ_REMEDY.into()),
    }
}

#[cfg(test)]
#[path = "reference_unavailable_tests.rs"]
mod tests;
