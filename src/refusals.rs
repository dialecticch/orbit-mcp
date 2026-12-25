//! Plain user-facing words for a refusal the module makes on chain. Generic Orbit infrastructure:
//! keyed by the module's own decoded error code, never by protocol, verb or template. The position
//! is named by its governing curator's label. How long a pause lasts is the chain's, so no time is
//! named.

use serde::Serialize;

/// Which way the refused action moves the position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leg {
    Out,
    In,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refusal {
    /// Stable and machine-readable: what the agent branches on.
    pub code: &'static str,
    /// Relayed to the user as it stands (`*_for_the_user`).
    pub status_for_the_user: String,
    /// The agent's instruction. Never relayed.
    pub next: &'static str,
    /// The user's real values the refusal hit, read when it was refused (seconds, basis points,
    /// base units). Absent when the refusal names no limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<serde_json::Value>,
}

pub const PRICE_OUT_OF_DATE: &str = "price_out_of_date";
/// A step of the action was refused by the contract it called.
pub const FAILED_STEP_REFUSED: &str = "failed_step_refused";

/// The plain words for a step of the action that the contract it called refused (the module's batch
/// VM reports `weiroll_execution_failed`). `None` for any other error.
///
/// The reason is read from the simulator's failing frame first
/// ([`crate::step_reason::read`]), and from the batch VM's own report only
/// when no frame was traced.
///
/// - A custom error the governing package declares (`declared`) is named:
///   its description when [`crate::owner_text::safe_clause`] passes it,
///   otherwise the declared name. Orbit adds no meaning of its own. A
///   declaration scoped to the contract that failed names the position
///   ("Vault A refused your withdrawal: …"). A chain-wide one does not say
///   which contract refused ("This step was refused: …").
/// - A custom error nothing declares: a few common ones are said in Orbit's own words
///   ([`crate::step_reason::StepReason::KnownError`]). For any other, the position refused, and Orbit
///   couldn't read the reason it gave. The selector stays in the technical
///   details only.
/// - A string reason, a panic or another error Orbit reads: refused
///   plainly, the text not quoted. A few common token texts are said in
///   Orbit's own words ([`crate::step_reason::StepReason::Known`]).
/// - The same when the failing call could not be traced (the network
///   connection refuses traces) and the batch VM saw no string: its report
///   cannot tell an empty revert from a custom error.
/// - "refused without giving a reason" only when the call returned no data
///   (or, never traced, when the batch VM saw none).
/// - The label is shown only when [`crate::owner_text::safe_label`] passes it.
pub fn for_failed_step(
    err: &makinax::ext::DecodedError,
    declared: &[makinax::ext::DeclaredError],
    label: Option<&str>,
    leg: Leg,
) -> Option<Refusal> {
    use crate::step_reason::StepReason;
    let (reason, _) = crate::step_reason::read(err, declared)?;
    let label = label.and_then(crate::owner_text::safe_label);
    let what = match leg {
        Leg::Out => "your withdrawal",
        Leg::In => "your deposit",
        Leg::Other => "this change",
    };
    let refused = match label.as_deref() {
        Some(l) => format!("{l} refused {what}"),
        None => "This change was refused".to_string(),
    };
    let short = short_of(err);
    let status_for_the_user = match reason {
        StepReason::Declared {
            name,
            description,
            scoped,
        } => {
            let words = description
                .as_deref()
                .and_then(crate::owner_text::safe_clause)
                .map(|c| plain_clause(&c))
                .unwrap_or(name);
            if scoped {
                format!("{refused}: {words}.")
            } else {
                format!("This step was refused: {words}.")
            }
        }
        StepReason::Known { words } | StepReason::KnownError { words, .. } => {
            format!("{refused}: {words}.")
        }
        // The balance below is the reason then, not an error Orbit couldn't read.
        StepReason::Unrecognized { .. }
        | StepReason::Unreadable
        | StepReason::Empty
        | StepReason::Untraced { .. }
            if short.is_some() =>
        {
            format!("{refused}.")
        }
        StepReason::Unrecognized { .. } | StepReason::Unreadable => match label.as_deref() {
            Some(l) => format!("{refused}. Orbit couldn't read the reason {l} gave."),
            None => format!("{refused}. Orbit couldn't read the reason given."),
        },
        StepReason::Empty
        | StepReason::Untraced {
            reason_given: false,
        } => format!("{refused} without giving a reason."),
        StepReason::Message
        | StepReason::Panic
        | StepReason::Other
        | StepReason::Untraced { reason_given: true } => format!("{refused}."),
    };
    let status_for_the_user = match short {
        Some(short) => format!("{status_for_the_user} {short}"),
        None => status_for_the_user,
    };
    Some(Refusal {
        code: FAILED_STEP_REFUSED,
        status_for_the_user,
        next: "Nothing was sent. Relay status_for_the_user as it stands, never the raw error. \
               Do not retry the same request unchanged: it is refused the same way.",
        limit: None,
    })
}

/// The balance the simulator found too small for the failed step (`insufficient_balance` in the
/// details), as a sentence. A fact beside the reason. `None` when it found none or a figure
/// doesn't read.
fn short_of(err: &makinax::ext::DecodedError) -> Option<String> {
    let row = err.details.as_ref()?["insufficient_balance"].get(0)?;
    let amount = |key: &str| row[key].as_str()?.parse::<alloy::primitives::U256>().ok();
    let decimals = u8::try_from(row["decimals"].as_u64()?).ok()?;
    let units = |v| crate::onboard::swap_exec::units(v, decimals);
    let symbol = row["symbol"]
        .as_str()
        .and_then(crate::onboard::swap_exec::safe_symbol)
        .unwrap_or_else(|| "of the token".into());
    Some(format!(
        "The Safe holds {} {symbol} and this needs {}.",
        units(amount("held_base_units")?),
        units(amount("needed_base_units")?),
    ))
}

/// Words that start a clause and read lowercase after a colon. Anything
/// else (a name, an acronym) keeps its case.
const LOWERED_OPENERS: &[&str] = &[
    "the",
    "a",
    "an",
    "this",
    "that",
    "these",
    "those",
    "your",
    "its",
    "it",
    "there",
    "no",
    "not",
    "only",
    "too",
    "withdrawals",
    "deposits",
    "redemptions",
    "requests",
];

/// A safe clause after a colon: its first word lowered when it is a common
/// opener ("The amount is low" → "the amount is low"); a name keeps its case
/// ("Microsoft's queue is closed").
fn plain_clause(clause: &str) -> String {
    let first = clause.split([' ', ',']).next().unwrap_or("");
    if LOWERED_OPENERS.contains(&first.to_ascii_lowercase().as_str()) {
        format!("{}{}", first.to_ascii_lowercase(), &clause[first.len()..])
    } else {
        clause.to_string()
    }
}

/// The refusal Orbit words for a decoded module error, or `None`.
pub fn for_onchain_error(code: &str, label: Option<&str>, leg: Leg) -> Option<Refusal> {
    match code {
        // The module refuses while a price it values with is older than its
        // limit. It resumes by itself when the price updates.
        "price_feed_stale" => {
            let status_for_the_user = match label {
                Some(l) => format!(
                    "{} paused while its price is out of date. They resume when the price updates.",
                    match leg {
                        Leg::Out => format!("Withdrawals from {l} are"),
                        Leg::In => format!("Deposits into {l} are"),
                        Leg::Other => format!("Changes to {l} are"),
                    }
                ),
                None => "This change is paused while a price it relies on is out of date. \
                         It resumes when the price updates."
                    .to_string(),
            };
            Some(Refusal {
                code: PRICE_OUT_OF_DATE,
                status_for_the_user,
                next: "Nothing was sent. Relay status_for_the_user as it stands, never the raw \
                       error. Do not retry now: a later simulation succeeds once the price \
                       has updated.",
                limit: None,
            })
        }
        _ => None,
    }
}

#[cfg(feature = "write")]
/// The module's own wait between guarded actions has not passed (`OngoingCooldown()`, a selector
/// the module error table does not list).
pub const WAIT_NOT_OVER: &str = "wait_not_over";
#[cfg(feature = "write")]
/// The module's value-loss check refused (`MaxValueLossExceeded`).
pub const LOSS_OVER_LIMIT: &str = "loss_over_limit";
#[cfg(feature = "write")]
/// The swap returned less than its floor (`AmountOutTooLow`).
pub const RETURN_BELOW_MINIMUM: &str = "return_below_minimum";

#[cfg(feature = "write")]
/// The module's `OngoingCooldown()` error selector, computed from its
/// signature (makina-x `Errors.OngoingCooldown`).
pub fn ongoing_cooldown_selector() -> String {
    let h = alloy::primitives::keccak256("OngoingCooldown()");
    format!("0x{}", alloy::primitives::hex::encode(&h[..4]))
}

#[cfg(feature = "write")]
/// Which of the module's waits or loss limits a refusal hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitKind {
    /// `swapCooldownDuration` / `maxSwapLossBps`.
    Trade,
    /// `instrCooldownDuration`; the loss limit for adding to a position
    /// (`maxPositionIncreaseLossBps`).
    PositionIn,
    /// `instrCooldownDuration`; the loss limit for taking money out of a
    /// position (`maxPositionDecreaseLossBps`).
    PositionOut,
    /// `bridgeCooldownDuration` / `getMaxBridgeLossBps(bridgeId)`.
    Network,
}

#[cfg(feature = "write")]
impl LimitKind {
    fn wait_name(self) -> &'static str {
        match self {
            LimitKind::Trade => "trade",
            LimitKind::PositionIn | LimitKind::PositionOut => "position",
            LimitKind::Network => "network_move",
        }
    }
}

#[cfg(feature = "write")]
/// A limit a refusal hit, with the values read when it was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimitHit {
    /// The wait set (`wait_s`) and, when Orbit could read the last guarded
    /// action's time, how long is left (`left_s`).
    Wait {
        kind: LimitKind,
        wait_s: u64,
        left_s: Option<u64>,
    },
    /// The limit (`limit_bps`) and Orbit's estimate of the loss, when it
    /// could price one.
    Loss {
        kind: LimitKind,
        limit_bps: u64,
        estimated_bps: Option<u64>,
    },
    /// What the trade was expected to return and its minimum, both in the
    /// bought token's base units, with the words shown for them.
    ReturnBelowMinimum {
        expected_raw: String,
        minimum_raw: String,
        expected_words: String,
        minimum_words: String,
    },
}

#[cfg(feature = "write")]
/// Basis points in plain percent: 50 → "0.5%", 125 → "1.25%", 100 → "1%".
pub fn bps_words(bps: u64) -> String {
    let whole = bps / 100;
    let frac = bps % 100;
    if frac == 0 {
        format!("{whole}%")
    } else if frac.is_multiple_of(10) {
        format!("{whole}.{}%", frac / 10)
    } else {
        format!("{whole}.{frac:02}%")
    }
}

#[cfg(feature = "write")]
/// A refusal that states the limit it hit, in the user's real values (read when it was refused,
/// never from the docs).
pub fn for_limit(hit: &LimitHit) -> Refusal {
    use crate::policy::engine::age_words;
    match hit {
        LimitHit::Wait {
            kind,
            wait_s,
            left_s,
        } => {
            let between = match kind {
                LimitKind::Trade => "This trade has to wait: the wait set between trades",
                LimitKind::PositionIn | LimitKind::PositionOut => {
                    "This change has to wait: the wait set between changes to the same position"
                }
                LimitKind::Network => {
                    "This move has to wait: the wait set between moves to another network"
                }
            };
            let status_for_the_user = match left_s {
                // Rounded UP past two minutes, so a retry at the time named
                // is never early.
                Some(left) => format!(
                    "{between} is {}, with {} left.",
                    age_words(*wait_s),
                    age_words(if *left >= 120 {
                        left.div_ceil(60) * 60
                    } else {
                        (*left).max(1)
                    })
                ),
                // The time left couldn't be read, so the whole wait is the most it can be: a retry
                // then is never early.
                None => format!(
                    "{between} is {}. Try again in {}.",
                    age_words(*wait_s),
                    age_words(*wait_s)
                ),
            };
            Refusal {
                code: WAIT_NOT_OVER,
                status_for_the_user,
                next: "Nothing was sent. Relay status_for_the_user as it stands, never the raw \
                       error. Retry the same request once limit.left_s has passed; only the \
                       Safe owner can change the wait.",
                // `left_s` is always there. When Orbit couldn't read the last action's time it is
                // the whole wait, an upper bound (`left_s_is_upper_bound`).
                limit: Some(serde_json::json!({
                    "wait": kind.wait_name(),
                    "wait_s": wait_s,
                    "left_s": left_s.unwrap_or(*wait_s),
                    "left_s_is_upper_bound": left_s.is_none(),
                })),
            }
        }
        LimitHit::Loss {
            kind,
            limit_bps,
            estimated_bps,
        } => {
            let which = match kind {
                LimitKind::Trade => "for a trade",
                LimitKind::PositionIn => "for adding to a position",
                LimitKind::PositionOut => "for taking money out of a position",
                LimitKind::Network => "for a move to another network",
            };
            // An estimate at or under the limit would contradict the refusal (a dust amount, or a
            // price that moved): only the limit is said, and the estimate stays in `limit` for the
            // agent.
            let shown = estimated_bps.filter(|est| est > limit_bps);
            let status_for_the_user = match shown {
                Some(est) => format!(
                    "This was refused because it would lose more value than your limit allows. \
                     The estimated loss is {}, and the limit {which} is {}.",
                    bps_words(est),
                    bps_words(*limit_bps)
                ),
                None => format!(
                    "This was refused because it would lose more value than your limit allows. \
                     The limit {which} is {}.",
                    bps_words(*limit_bps)
                ),
            };
            Refusal {
                code: LOSS_OVER_LIMIT,
                status_for_the_user,
                next: "Nothing was sent. Relay status_for_the_user as it stands, never the raw \
                       error. Do not retry unchanged: a smaller amount or a fresh price may \
                       pass; only the Safe owner can change the limit.",
                limit: Some(serde_json::json!({
                    "limit_bps": limit_bps,
                    "estimated_loss_bps": estimated_bps,
                    "estimate_within_limit": estimated_bps.is_some_and(|e| e <= *limit_bps),
                })),
            }
        }
        LimitHit::ReturnBelowMinimum {
            expected_raw,
            minimum_raw,
            expected_words,
            minimum_words,
        } => Refusal {
            code: RETURN_BELOW_MINIMUM,
            status_for_the_user: format!(
                "This trade was refused because it would return less than the minimum. It was \
                 expected to return {expected_words}, and the minimum is {minimum_words}."
            ),
            next: "Nothing was sent. Relay status_for_the_user as it stands, never the raw \
                   error. The price moved since the quote: get a fresh quote and simulate again.",
            limit: Some(serde_json::json!({
                "expected_out_raw": expected_raw,
                "min_output_amount_raw": minimum_raw,
            })),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_price_pauses_the_named_position_in_plain_words() {
        let words = |label, leg| {
            for_onchain_error("price_feed_stale", label, leg)
                .map(|r| (r.code, r.status_for_the_user))
        };
        assert_eq!(
            words(Some("Apple"), Leg::Out),
            Some((PRICE_OUT_OF_DATE, "Withdrawals from Apple are paused while its price is out of date. They resume when the price updates.".to_string()))
        );
        assert_eq!(
            words(Some("Apple"), Leg::In).unwrap().1,
            "Deposits into Apple are paused while its price is out of date. They resume when the price updates."
        );
        assert_eq!(
            words(Some("Apple"), Leg::Other).unwrap().1,
            "Changes to Apple are paused while its price is out of date. They resume when the price updates."
        );
        assert_eq!(
            words(None, Leg::Out).unwrap().1,
            "This change is paused while a price it relies on is out of date. It resumes when the price updates."
        );
    }

    #[test]
    fn only_errors_orbit_words_get_a_refusal_and_its_words_are_plain() {
        assert!(for_onchain_error("vault_paused", Some("Apple"), Leg::Out).is_none());
        assert!(for_onchain_error("price_feed_route_not_registered", None, Leg::Out).is_none());
        for leg in [Leg::Out, Leg::In, Leg::Other] {
            for label in [Some("Apple"), None] {
                let r = for_onchain_error("price_feed_stale", label, leg).unwrap();
                assert!(
                    crate::onboard::owner_words::jargon(&r.status_for_the_user, &[]).is_empty(),
                    "{}",
                    r.status_for_the_user
                );
                assert!(
                    !r.status_for_the_user.contains("0x") && !r.status_for_the_user.contains('_')
                );
            }
        }
    }

    #[cfg(feature = "write")]
    #[test]
    fn a_wait_refusal_states_the_wait_set_and_the_time_left() {
        let r = for_limit(&LimitHit::Wait {
            kind: LimitKind::Trade,
            wait_s: 600,
            left_s: Some(230),
        });
        assert_eq!(r.code, WAIT_NOT_OVER);
        assert_eq!(
            r.status_for_the_user,
            "This trade has to wait: the wait set between trades is 10 minutes, with 4 minutes left."
        );
        assert_eq!(r.limit.as_ref().unwrap()["wait_s"], 600);
        assert_eq!(r.limit.as_ref().unwrap()["left_s"], 230);
        assert_eq!(r.limit.as_ref().unwrap()["wait"], "trade");
        let r = for_limit(&LimitHit::Wait {
            kind: LimitKind::PositionOut,
            wait_s: 120,
            left_s: Some(45),
        });
        assert_eq!(
            r.status_for_the_user,
            "This change has to wait: the wait set between changes to the same position is 2 minutes, with 45 seconds left."
        );
        let r = for_limit(&LimitHit::Wait {
            kind: LimitKind::Network,
            wait_s: 3_600,
            left_s: None,
        });
        // The time left is always there; unread, it is the whole wait.
        assert_eq!(
            r.status_for_the_user,
            "This move has to wait: the wait set between moves to another network is 1 hour. Try again in 1 hour."
        );
        assert_eq!(r.limit.as_ref().unwrap()["left_s"], 3_600);
        assert_eq!(r.limit.as_ref().unwrap()["left_s_is_upper_bound"], true);
    }

    #[cfg(feature = "write")]
    #[test]
    fn a_loss_refusal_states_the_estimate_and_the_limit() {
        let r = for_limit(&LimitHit::Loss {
            kind: LimitKind::Trade,
            limit_bps: 50,
            estimated_bps: Some(120),
        });
        assert_eq!(r.code, LOSS_OVER_LIMIT);
        assert_eq!(
            r.status_for_the_user,
            "This was refused because it would lose more value than your limit allows. The estimated loss is 1.2%, and the limit for a trade is 0.5%."
        );
        assert_eq!(r.limit.as_ref().unwrap()["limit_bps"], 50);
        assert_eq!(r.limit.as_ref().unwrap()["estimated_loss_bps"], 120);
        let r = for_limit(&LimitHit::Loss {
            kind: LimitKind::PositionOut,
            limit_bps: 25,
            estimated_bps: None,
        });
        assert_eq!(
            r.status_for_the_user,
            "This was refused because it would lose more value than your limit allows. The limit for taking money out of a position is 0.25%."
        );
        // A dust swap (estimate 0.08%, limit 0.5%) never says a loss under the limit was over it.
        let r = for_limit(&LimitHit::Loss {
            kind: LimitKind::Trade,
            limit_bps: 50,
            estimated_bps: Some(8),
        });
        assert_eq!(r.code, LOSS_OVER_LIMIT);
        assert_eq!(
            r.status_for_the_user,
            "This was refused because it would lose more value than your limit allows. The limit for a trade is 0.5%."
        );
        assert_eq!(r.limit.as_ref().unwrap()["estimated_loss_bps"], 8);
        assert_eq!(r.limit.as_ref().unwrap()["estimate_within_limit"], true);
    }

    #[cfg(feature = "write")]
    #[test]
    fn a_minimum_return_refusal_states_the_expected_and_the_minimum() {
        let r = for_limit(&LimitHit::ReturnBelowMinimum {
            expected_raw: "100500000".into(),
            minimum_raw: "99900000".into(),
            expected_words: "100.5 USDC".into(),
            minimum_words: "99.9 USDC".into(),
        });
        assert_eq!(r.code, RETURN_BELOW_MINIMUM);
        assert_eq!(
            r.status_for_the_user,
            "This trade was refused because it would return less than the minimum. It was expected to return 100.5 USDC, and the minimum is 99.9 USDC."
        );
        assert_eq!(
            r.limit.as_ref().unwrap()["min_output_amount_raw"],
            "99900000"
        );
    }

    #[cfg(feature = "write")]
    #[test]
    fn limit_words_are_plain() {
        assert_eq!(bps_words(50), "0.5%");
        assert_eq!(bps_words(125), "1.25%");
        assert_eq!(bps_words(100), "1%");
        assert_eq!(bps_words(5), "0.05%");
        let hits = [
            LimitHit::Wait {
                kind: LimitKind::PositionIn,
                wait_s: 30,
                left_s: Some(3),
            },
            LimitHit::Loss {
                kind: LimitKind::Network,
                limit_bps: 10,
                estimated_bps: Some(11),
            },
            LimitHit::Loss {
                kind: LimitKind::PositionIn,
                limit_bps: 10,
                estimated_bps: None,
            },
        ];
        for h in &hits {
            let r = for_limit(h);
            assert!(
                crate::onboard::owner_words::jargon(&r.status_for_the_user, &[]).is_empty(),
                "{}",
                r.status_for_the_user
            );
            assert!(!r.status_for_the_user.contains('_') && !r.status_for_the_user.contains("0x"));
        }
    }
}
