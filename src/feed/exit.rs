//! How a position is left, beside the curator's `liquidity.exit_capacity_24h`.
//!
//! Some positions have no amount that can be withdrawn at once: a vault with a withdrawal queue, or
//! a loan, which ends by repaying. For these the curator publishes no exit capacity. It is absent,
//! never zero, because the exit-capacity limit refuses an increase against a zero.
//!
//! Information only. No limit reads anything in this module.

use serde::{Deserialize, Serialize};

/// The curator's signed facts about a withdrawal queue (`exit_queue`). A fact the curator couldn't
/// read is left out, never sent as zero.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExitQueue {
    /// The shortest wait the vault sets between the request and the payout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_wait_hours: Option<u32>,
    /// The fastest of the counted withdrawals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fastest_hours: Option<u32>,
    /// Half of the counted withdrawals were ready within this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usual_hours: Option<u32>,
    /// The slowest of the counted withdrawals. The curator leaves it out when somebody has waited
    /// longer than that already; the usual time then stands beside `oldest_waiting_hours`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slowest_hours: Option<u32>,
    /// How many settled withdrawals these times come from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawals_counted: Option<u32>,
    /// The number of days those withdrawals were looked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_days: Option<u32>,
    /// Requests not settled yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_requests: Option<u32>,
    /// How long the oldest of those has waited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest_waiting_hours: Option<u32>,
    /// It was made before the period the curator looks at, so it has waited at least that long.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest_waiting_at_least: Option<bool>,
    /// The smallest withdrawal the vault accepts, in shares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum_shares: Option<String>,
    /// The payout is the lower of the value at the request and the value at settlement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pays_the_lower_value: Option<bool>,
    /// Whether a request can be taken back before it is settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_be_taken_back: Option<bool>,
    /// The symbol of the token the vault pays out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_in: Option<String>,
    /// The paid token has a price of its own that moves (a stock token, for example).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_in_moves: Option<bool>,
    /// Whether the minimum given with a request still counts when the request is settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum_holds_at_settlement: Option<bool>,
    /// When the curator read these facts (RFC 3339).
    pub as_of: String,
}

/// For the agent that prepares a request: its minimum is no protection while it waits.
pub const MINIMUM_NOTE: &str = "The minimum you give with the request is checked only when you ask, \
     not at settlement. It doesn't protect you from a fall while you wait.";

/// Longer than any wait worth naming (ten years); a figure above it is an error, not a fact.
const MAX_HOURS: u32 = 87_600;

/// Reads `exit_queue`. `None` with a note when the block is unusable as a whole; a single fact that
/// can't be right is left out on its own.
pub fn parse_exit_queue(
    raw: Option<&serde_json::Value>,
    notes: &mut Vec<String>,
) -> Option<ExitQueue> {
    let v = match raw {
        None | Some(serde_json::Value::Null) => return None,
        Some(v) => v,
    };
    let mut q: ExitQueue = match serde_json::from_value(v.clone()) {
        Ok(q) => q,
        Err(e) => {
            notes.push(format!("exit_queue omitted (shape did not parse: {e})"));
            return None;
        }
    };
    if chrono::DateTime::parse_from_rfc3339(&q.as_of).is_err() {
        notes.push("exit_queue omitted (as_of is not a time)".into());
        return None;
    }
    let mut dropped = false;
    for hours in [
        &mut q.fixed_wait_hours,
        &mut q.fastest_hours,
        &mut q.usual_hours,
        &mut q.slowest_hours,
        &mut q.oldest_waiting_hours,
    ] {
        if hours.is_some_and(|h| h > MAX_HOURS) {
            *hours = None;
            dropped = true;
        }
    }
    // The times stand only with the number of withdrawals behind them.
    let counted = q.withdrawals_counted.is_some_and(|n| n > 0);
    let times: Vec<u32> = [q.fastest_hours, q.usual_hours, q.slowest_hours]
        .into_iter()
        .flatten()
        .collect();
    if !times.is_empty() && !(counted && times.is_sorted()) {
        q.fastest_hours = None;
        q.usual_hours = None;
        q.slowest_hours = None;
        dropped = true;
    }
    if q.minimum_shares.as_deref().is_some_and(|m| !is_amount(m)) {
        q.minimum_shares = None;
        dropped = true;
    }
    if q.paid_in.as_deref().is_some_and(|s| !is_symbol(s)) {
        q.paid_in = None;
        dropped = true;
    }
    if dropped {
        notes.push("exit_queue: a value that can't be right was left out".into());
    }
    Some(q)
}

/// A token symbol short and plain enough to stand in a sentence.
fn is_symbol(s: &str) -> bool {
    (1..=12).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// A plain positive decimal. Besides a symbol, the only text of the curator inside a sentence.
fn is_amount(s: &str) -> bool {
    let (whole, part) = s.split_once('.').unwrap_or((s, "0"));
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    s.len() <= 40 && digits(whole) && digits(part) && s.bytes().any(|b| (b'1'..=b'9').contains(&b))
}

/// Deserializing a stored or test `PositionFeed`: the same tolerant read, so `exit_queue` can never
/// fail a position.
pub(super) fn tolerant_exit_queue<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<ExitQueue>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(parse_exit_queue(Some(&v), &mut Vec::new()))
}

fn count(n: u32, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// From this many withdrawals on, their middle is worth calling usual.
const ENOUGH_TO_SAY_USUALLY: u32 = 5;

impl ExitQueue {
    /// The facts as sentences, composed by Orbit. A fact that is missing is not mentioned, except
    /// how long it takes: the reader has to know that nobody can say it.
    pub fn words(&self) -> String {
        let mut out = String::from(
            "Leaving goes through a queue: you ask to withdraw, the vault's operator settles it, \
             then you collect.",
        );
        let hours = |h: u32| count(h, "hour", "hours");
        let oldest = self
            .oldest_waiting_hours
            .filter(|_| self.waiting_requests.is_some_and(|n| n > 0))
            .map(|h| match self.oldest_waiting_at_least {
                Some(true) => format!("at least {}", hours(h)),
                _ => hours(h),
            });
        let over = self
            .period_days
            .map(|d| format!(" in the last {}", count(d, "day", "days")))
            .unwrap_or_default();
        if self.can_be_taken_back == Some(false) {
            out.push_str(" A request can't be taken back.");
        }
        if let Some(h) = self.fixed_wait_hours.filter(|h| *h > 0) {
            out.push_str(&format!(
                " Nothing is settled before {} {} passed.",
                hours(h),
                if h == 1 { "has" } else { "have" }
            ));
        }
        if self.pays_the_lower_value == Some(true) {
            out.push_str(
                " You get the lower of the value when you ask and the value at settlement, so a \
                 fall while you wait is yours and a rise isn't.",
            );
        }
        if let Some(token) = &self.paid_in {
            out.push_str(&format!(" You're paid in {token}"));
            out.push_str(if self.paid_in_moves == Some(true) {
                ", so its price stays your risk until you sell it."
            } else {
                "."
            });
        }
        match (
            self.withdrawals_counted,
            self.usual_hours,
            self.slowest_hours,
        ) {
            (Some(0), ..) => out.push_str(&format!(
                " No withdrawal was settled{over}, so nobody can say how long it takes."
            )),
            (Some(n), Some(usual), Some(slowest)) if n >= ENOUGH_TO_SAY_USUALLY => {
                out.push_str(&format!(
                    " It usually took {}, the slowest took {} ({n} withdrawals{over}). It can take \
                     longer.",
                    hours(usual),
                    hours(slowest),
                ));
            }
            // Somebody has waited longer than all of these took: that wait is said below.
            (Some(n), Some(usual), None) if n >= ENOUGH_TO_SAY_USUALLY && oldest.is_some() => {
                out.push_str(&format!(
                    " It usually took {} ({n} withdrawals{over}). It can take much longer.",
                    hours(usual),
                ));
            }
            (Some(1), _, Some(slowest)) => out.push_str(&format!(
                " The only withdrawal{over} took {}. It can take longer.",
                hours(slowest)
            )),
            (Some(n), _, Some(slowest)) if n < ENOUGH_TO_SAY_USUALLY => {
                let took = match self.fastest_hours {
                    Some(fastest) => format!("between {fastest} and {}", hours(slowest)),
                    None => format!("up to {}", hours(slowest)),
                };
                out.push_str(&format!(
                    " The last {n} withdrawals{over} took {took}. It can take longer."
                ));
            }
            _ => out.push_str(" Orbit can't say right now how long it has been taking."),
        }
        if let Some(n) = self.waiting_requests {
            let waiting = match (n, oldest) {
                (0, _) => "no withdrawal was waiting".to_owned(),
                (1, None) => "1 withdrawal was waiting".to_owned(),
                (1, Some(h)) => format!("1 withdrawal had been waiting for {h}"),
                (n, None) => format!("{n} withdrawals were waiting"),
                (n, Some(h)) => format!("{n} withdrawals were waiting, the oldest for {h}"),
            };
            out.push_str(&format!(" At {}, {waiting}.", minute(&self.as_of)));
        } else {
            // Figures never stand without their time.
            out.push_str(&format!(" Read at {}.", minute(&self.as_of)));
        }
        if let Some(min) = &self.minimum_shares {
            out.push_str(&format!(" The smallest withdrawal is {min} shares."));
        }
        out
    }
}

/// A time as a reader sees it. It was checked when it was read.
fn minute(as_of: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(as_of)
        .map(|t| t.to_utc().format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|_| "the last reading".into())
}

/// A pool that pays out in its own mix of coins (`exit_mix`). Leaving isn't held back by the balance
/// of one coin, so there is no single amount to publish.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExitMix {
    pub coins: Vec<MixCoin>,
    /// When the curator read the mix (RFC 3339).
    pub as_of: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MixCoin {
    pub symbol: String,
    pub percent: u8,
}

/// Reads `exit_mix`. A mix is said as a whole or not at all: with one coin missing it would mislead.
pub fn parse_exit_mix(raw: Option<&serde_json::Value>, notes: &mut Vec<String>) -> Option<ExitMix> {
    let v = match raw {
        None | Some(serde_json::Value::Null) => return None,
        Some(v) => v,
    };
    let mix = serde_json::from_value::<ExitMix>(v.clone())
        .ok()
        .filter(|m| {
            let sum: u32 = m.coins.iter().map(|c| u32::from(c.percent)).sum();
            (2..=8).contains(&m.coins.len())
                // Rounded shares may miss 100 by a little.
                && (98..=102).contains(&sum)
                && m.coins.iter().all(|c| is_symbol(&c.symbol))
                && chrono::DateTime::parse_from_rfc3339(&m.as_of).is_ok()
        });
    if mix.is_none() {
        notes.push("exit_mix omitted (not a readable mix of coins)".into());
    }
    mix
}

pub(super) fn tolerant_exit_mix<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<ExitMix>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(parse_exit_mix(Some(&v), &mut Vec::new()))
}

impl ExitMix {
    pub fn words(&self) -> String {
        let coins: Vec<String> = self
            .coins
            .iter()
            .map(|c| format!("{}% {}", c.percent, c.symbol))
            .collect();
        format!(
            "You're paid in all of the pool's coins, in its current mix: at {} about {}. Turning \
             them into one coin is a separate swap with its own cost.",
            minute(&self.as_of),
            coins.join(" and "),
        )
    }
}

/// What to say about leaving a loan.
pub const LOAN_WORDS: &str =
    "This is a loan. You leave it by repaying, so there is no amount to withdraw.";

impl super::PositionFeed {
    /// What the agent has to know about the minimum it gives with a withdrawal request.
    pub fn exit_minimum_note(&self) -> Option<&'static str> {
        (self.exit_queue.as_ref()?.minimum_holds_at_settlement == Some(false))
            .then_some(MINIMUM_NOTE)
    }

    /// What a simulation says about leaving: before a deposit, and with the request to withdraw.
    /// Nothing for any other action, and nothing for a loan, whose way out is no surprise.
    pub fn exit_notes(&self, is_increase: bool, starts_exit: bool) -> Vec<String> {
        if !(is_increase || starts_exit) || self.leg_kind.as_deref() == Some("debt") {
            return Vec::new();
        }
        let minimum = self.exit_minimum_note().filter(|_| starts_exit);
        self.exit_words()
            .into_iter()
            .chain(minimum.map(str::to_owned))
            .collect()
    }

    /// How this position is left, in words, when it has no withdrawable amount for a known reason.
    /// It stands beside the warning about the missing figure and never replaces it.
    pub fn exit_words(&self) -> Option<String> {
        if self.leg_kind.as_deref() == Some("debt") {
            return Some(LOAN_WORDS.into());
        }
        self.exit_queue
            .as_ref()
            .map(ExitQueue::words)
            .or_else(|| self.exit_mix.as_ref().map(ExitMix::words))
    }
}

#[cfg(test)]
#[path = "exit_tests.rs"]
mod tests;
