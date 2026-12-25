//! What a percentage limit's refusal says about money its total leaves out.
//!
//! The total the limits divide by is the cautious one: it leaves out Hyperliquid and transfers still
//! on their way between the user's own Safes. That is on purpose. A refusal that doesn't say so
//! reads like a wrong total. This module changes words only, never a decision.

use super::global_eval::Denial;
use crate::portfolio::exposure::AtRiskOp;

/// The refusals that compare a share with the total. Not their "can't be checked" variants: those
/// say themselves what is missing.
const SHARE_RULES: &[&str] = &[
    "global.caps.concentration",
    "global.caps.protocol_concentration",
    "chains.max_nav_allocation_pct",
];

/// Said when the total has no Hyperliquid money in it.
pub const HYPERLIQUID_LEFT_OUT: &str = "This total leaves out money on Hyperliquid on purpose, so it can be smaller than what you own.";

/// One transfer the total leaves out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnItsWay {
    pub value: String,
    pub currency: String,
    pub from: String,
    pub to: String,
    /// It has arrived, and Orbit is still matching it.
    pub arrived: bool,
}

impl OnItsWay {
    /// `scale` gives the sending Safe's network, accounting currency and decimals. A transfer without
    /// a value, or from a Safe that isn't in the reading, isn't mentioned.
    pub fn from_op<'a>(
        op: &AtRiskOp,
        scale: impl Fn(&str) -> Option<(&'a str, &'a str, u8)>,
    ) -> Option<Self> {
        // Only what is known: sent and not there yet, or arrived. A transfer whose record says
        // anything else (timed out, refunded, failed) isn't mentioned.
        let known = if op.arrived {
            !matches!(op.state.as_str(), "refunded" | "failed")
        } else {
            op.state == "sent"
        };
        if !known {
            return None;
        }
        let value = op.value_raw.filter(|v| v.is_positive())?;
        let (from, currency, decimals) = scale(&op.from_safe)?;
        Some(Self {
            value: value.humanize(decimals),
            currency: currency.to_owned(),
            from: from.to_owned(),
            to: op.dest_chain.clone(),
            arrived: op.arrived,
        })
    }
}

/// Adds to a share refusal what its total leaves out. Any other refusal comes back unchanged.
pub fn explain(denial: Denial, leaves_out_hyperliquid: bool, on_its_way: &[OnItsWay]) -> Denial {
    if !SHARE_RULES.contains(&denial.rule.as_str()) {
        return denial;
    }
    let mut words = Vec::new();
    if leaves_out_hyperliquid {
        words.push(HYPERLIQUID_LEFT_OUT.to_owned());
    }
    for t in on_its_way {
        words.push(if t.arrived {
            format!(
                "{} {} from {} has arrived on {}, but Orbit is still matching it, so it isn't counted in this total yet.",
                t.value, t.currency, t.from, t.to
            )
        } else {
            format!(
                "{} {} is still on its way from {} to {} and isn't counted in this total yet.",
                t.value, t.currency, t.from, t.to
            )
        });
    }
    if on_its_way.iter().any(|t| !t.arrived) {
        words.push("Simulate again once it has arrived.".into());
    }
    if words.is_empty() {
        return denial;
    }
    Denial {
        explanation: format!("{} {}", denial.explanation, words.join(" ")),
        ..denial
    }
}
