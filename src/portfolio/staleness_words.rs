//! What the owner reads when balances are old, and the agent's technical note
//! beside it. The owner page leaves out every warning that starts with
//! [`super::TECHNICAL_NOTE`]; agents read both.

use super::TECHNICAL_NOTE;

/// The agent's step beside [`past_activity_unreadable_warning`],
/// behind the technical prefix so the owner page leaves it out.
pub const PAST_ACTIVITY_AGENT_NOTE: &str =
    "technical: run health_check to see how to fix this Safe's network connection";

/// How long ago, in the owner's words ("2 days", "5 minutes").
pub fn age_words(seconds: i64) -> String {
    let plural = |n: i64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    match seconds.max(0) {
        s if s < 120 => plural(s, "second"),
        s if s < 2 * 3600 => plural(s / 60, "minute"),
        s if s < 2 * 86_400 => plural(s / 3600, "hour"),
        s => plural(s / 86_400, "day"),
    }
}

/// A snapshot older than its poll allows. The owner reads when the
/// balances were last updated; the agent's figures and its step (`fresh`)
/// are a technical note beside it.
pub fn stale_snapshot_warnings(age_s: i64, poll_interval_s: u64) -> [String; 2] {
    [
        format!("Your balances were last updated {} ago.", age_words(age_s)),
        format!(
            "{TECHNICAL_NOTE}accounting data is {age_s}s old (poll interval {poll_interval_s}s); \
             pass fresh=true for a live read"
        ),
    ]
}

#[cfg(test)]
#[path = "staleness_words_tests.rs"]
mod tests;
