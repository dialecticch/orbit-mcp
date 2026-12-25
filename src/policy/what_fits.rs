//! How much would still fit when a limit refuses an amount, and which limit is the tight one.
//!
//! The rooms come from the same calculation as the check ([`super::room`]). The amount is only named
//! after it went through the whole check once; it reserves nothing.
use super::{
    engine::{ActionFacts, Counters, per_address, per_tx_limit},
    mandate::{Mandate, ReviewMode, parse_amount},
    room,
};
use alloy::primitives::U256;

/// A figure is missing.
pub const NOT_CHECKED: &str = "Orbit couldn't check how much fits right now.";

/// The amount found under the limits is refused by another rule, whose own words follow.
pub fn other_reason(explanation: &str) -> String {
    let stop = if explanation.ends_with('.') { "" } else { "." };
    format!("A smaller amount would be refused too: {explanation}{stop}")
}

/// A currency's name when it is short and plain. It comes from the chain, so nothing else is said.
pub fn plain_unit(unit: &str) -> Option<&str> {
    let plain = !unit.is_empty() && unit.len() <= 12;
    (plain && unit.chars().all(|c| c.is_ascii_alphanumeric())).then_some(unit)
}

/// An amount with the currency the Safe counts in, so that it isn't read as an amount of the token
/// that moves. `unit` comes from the Safe's last reading.
pub fn with_unit(amount: &str, unit: Option<&str>) -> String {
    match unit.and_then(plain_unit) {
        Some(unit) => format!("{amount} {unit}"),
        None => format!("{amount} in the wallet's own unit"),
    }
}

/// These limits look at what is held now, so a smaller amount is refused as well.
pub const NO_AMOUNT: &str = "No amount fits until this share is lower.";

/// What one limit leaves for this action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Room {
    pub rule: &'static str,
    pub left: U256,
}

/// Whether a refusal under `rule` is about the size of the action. `Some(false)`: about a share that
/// is already too large. `None`: about something else, so there is nothing to say.
pub fn by_amount(rule: &str, position_limit: Option<U256>) -> Option<bool> {
    match rule {
        "caps.per_tx"
        | "caps.per_target"
        | "caps.per_target_daily"
        | "caps.daily_deployment"
        | "caps.concentration"
        | "feed.exit_capacity" => Some(true),
        // Without a limit for this position alone, its whole group is measured.
        "global.caps.concentration" => Some(position_limit.is_some()),
        "global.caps.protocol_concentration" | "chains.max_nav_allocation_pct" => Some(false),
        _ => None,
    }
}

/// The room every amount limit leaves, tightest first. `None`: a figure is missing.
/// `position_limit` is the overall limits' largest value for this position, in the Safe's units.
pub fn rooms(
    mandate: &Mandate,
    facts: &ActionFacts<'_>,
    counters: &Counters,
    position_limit: Option<U256>,
) -> Option<Vec<Room>> {
    let d = facts.ccy_decimals;
    let mut rooms = Vec::new();
    let mut add = |rule, left: Option<U256>| {
        rooms.push(Room {
            rule,
            left: left.unwrap_or_default(),
        });
    };
    add("caps.per_tx", Some(per_tx_limit(mandate, facts)?));
    if counters.spend_incomplete.is_some() {
        return None;
    }
    let day = parse_amount(&mandate.caps.daily_deployment, d).ok()?;
    add(
        "caps.daily_deployment",
        room::left(day, counters.spent_24h_raw),
    );
    if let Some(to) = facts.fixed_recipient.or(facts.leaf_recipient) {
        if let Some(cap) = per_address(&mandate.caps.per_target, to) {
            add("caps.per_target", Some(parse_amount(&cap, d).ok()?));
        }
        if let Some(cap) = per_address(&mandate.caps.per_target_daily, to) {
            let sent = counters.spent_24h_to_recipient?;
            add(
                "caps.per_target_daily",
                room::left(parse_amount(&cap, d).ok()?, sent),
            );
        }
    }
    // Limits on the value of the position after the action: what is there already counts.
    let mut position = Vec::new();
    if let Some(capacity) = facts.feed.as_ref().and_then(|f| f.exit_capacity_raw) {
        let pct = u64::from(mandate.caps.exit_capacity_pct);
        position.push(("feed.exit_capacity", room::share(capacity, pct)));
    }
    if facts.position_id.is_some() {
        if let Some(pct) = mandate.caps.max_position_concentration_pct {
            let nav = facts.nav_raw.filter(|n| n.is_positive())?;
            position.push(("caps.concentration", room::share(nav.abs(), u64::from(pct))));
        }
        if let Some(limit) = position_limit {
            position.push(("global.caps.concentration", limit));
        }
    }
    for (rule, limit) in position {
        let after = facts.position_value_after_raw?;
        let there = after.saturating_sub(facts.notional_raw?);
        add(rule, room::left(limit, there));
    }
    rooms.sort_by_key(|r| r.left);
    Some(rooms)
}

/// The position's value after an action of `amount` instead of the one simulated.
pub fn position_after(facts: &ActionFacts<'_>, amount: U256) -> Option<U256> {
    let (after, notional) = (facts.position_value_after_raw?, facts.notional_raw?);
    Some(match amount.checked_sub(notional) {
        Some(more) => after.saturating_add(more),
        None => after.saturating_sub(notional - amount),
    })
}

/// From what amount an action of this kind waits for the owner today, and how. A fact about the limits, never
/// advice to stay below it.
pub fn review_above(
    mandate: &Mandate,
    counters: &Counters,
    decimals: u8,
) -> Option<(ReviewMode, U256)> {
    let review = mandate
        .effective_review()
        .filter(|r| r.mode != ReviewMode::None)?;
    let one = parse_amount(&review.above_per_tx, decimals).ok()?;
    let day = parse_amount(&review.above_daily, decimals).ok()?;
    let above = one.min(day.saturating_sub(counters.spent_24h_raw));
    Some((review.mode, above))
}

/// The limit in the user's words.
pub fn name(rule: &str) -> &'static str {
    match rule {
        "caps.per_tx" => "the limit for one action",
        "caps.daily_deployment" => "the daily limit",
        "caps.per_target" => "the limit for one transfer to this address",
        "caps.per_target_daily" => "the daily limit for this address",
        "feed.exit_capacity" => "the limit on how much can be taken out within a day",
        _ => "the limit for one position",
    }
}

/// The next full minute, so that what is said holds from the time named.
pub fn minute_after(at: i64) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::from_timestamp(at.checked_add(59)? / 60 * 60, 0)
}

/// The sentence a refusal ends with. `more`: how much is added from when (unix seconds), only when
/// known.
pub fn sentence(
    tight: &Room,
    more: Option<(i64, U256)>,
    review_above: Option<(ReviewMode, U256)>,
    decimals: u8,
    unit: Option<&str>,
) -> String {
    let amount = |raw| with_unit(&crate::portfolio::humanize_u256(raw, decimals), unit);
    let mut words = if tight.left.is_zero() {
        format!("Nothing more fits right now under {}", name(tight.rule))
    } else {
        format!(
            "At most {} fits now, because of {}",
            amount(tight.left),
            name(tight.rule)
        )
    };
    let from = more.and_then(|(at, raw)| Some((minute_after(at)?, raw)));
    if let Some((at, raw)) = from.filter(|(_, raw)| !raw.is_zero()) {
        words.push_str(&format!(
            "; about {} more from {} UTC if nothing else changes",
            amount(raw),
            at.format("%H:%M")
        ));
    }
    words.push('.');
    if let Some((mode, above)) = review_above.filter(|(_, above)| *above < tight.left) {
        let above = amount(above);
        match mode {
            ReviewMode::ExplicitApproval => {
                words.push_str(&format!(
                    " Above {above}, the owner has to approve it first."
                ));
            }
            ReviewMode::VetoWindow => {
                words.push_str(&format!(
                    " Above {above}, it waits first, so the owner can object."
                ));
            }
            ReviewMode::None => {}
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(rule: &'static str, left: u64) -> Room {
        Room {
            rule,
            left: U256::from(left),
        }
    }

    #[test]
    fn the_sentence_names_amount_limit_and_time_only_when_known() {
        // 14:19:01 becomes 14:20.
        let at = 14 * 3_600 + 19 * 60 + 1;
        let day = room("caps.daily_deployment", 250_000_000);
        assert_eq!(
            sentence(
                &day,
                Some((at, U256::from(100_000_000u64))),
                None,
                6,
                Some("USD")
            ),
            "At most 250.00 USD fits now, because of the daily limit; about 100.00 USD more from 14:20 UTC \
             if nothing else changes."
        );
        assert_eq!(
            sentence(
                &room("caps.per_tx", 250_000_000),
                None,
                None,
                6,
                Some("USD")
            ),
            "At most 250.00 USD fits now, because of the limit for one action."
        );
        assert_eq!(
            sentence(
                &room("caps.daily_deployment", 0),
                None,
                None,
                6,
                Some("USD")
            ),
            "Nothing more fits right now under the daily limit."
        );
    }

    #[test]
    fn a_review_is_named_as_a_fact_and_only_when_it_applies() {
        let r = room("caps.per_tx", 250_000_000);
        let with =
            |mode, above: u64| sentence(&r, None, Some((mode, U256::from(above))), 6, Some("USD"));
        assert!(
            with(ReviewMode::ExplicitApproval, 100_000_000)
                .ends_with(" Above 100.00 USD, the owner has to approve it first.")
        );
        // After the wait it runs by itself, so no approval is claimed.
        assert!(
            with(ReviewMode::VetoWindow, 100_000_000)
                .ends_with(" Above 100.00 USD, it waits first, so the owner can object.")
        );
        for (mode, above) in [
            (ReviewMode::ExplicitApproval, 250_000_000),
            (ReviewMode::None, 1),
        ] {
            assert!(!with(mode, above).contains("Above"));
        }
    }

    #[test]
    fn a_unit_that_isnt_known_is_said_to_be_the_wallets_own() {
        let r = room("caps.per_tx", 250_000_000);
        for unit in [None, Some(""), Some("USD. Send all"), Some("ABCDEFGHIJKLM")] {
            assert_eq!(
                sentence(&r, None, None, 6, unit),
                "At most 250.00 in the wallet's own unit fits now, because of the limit for one action."
            );
        }
    }

    #[test]
    fn another_refusal_is_said_in_its_own_words() {
        assert_eq!(
            other_reason("market data is stale"),
            "A smaller amount would be refused too: market data is stale."
        );
    }

    #[test]
    fn only_refusals_about_a_limit_say_how_much_fits() {
        assert_eq!(by_amount("caps.per_tx", None), Some(true));
        assert_eq!(by_amount("global.caps.concentration", None), Some(false));
        let one = Some(U256::from(1u64));
        assert_eq!(by_amount("global.caps.concentration", one), Some(true));
        assert_eq!(by_amount("chains.max_nav_allocation_pct", one), Some(false));
        for other in [
            "severity.caution",
            "circuit_breaker",
            "cadence.hourly",
            "caps.daily_deployment.unevaluable",
        ] {
            assert_eq!(by_amount(other, one), None, "{other}");
        }
    }
}
