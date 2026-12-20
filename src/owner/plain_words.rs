//! Orbit's records in the owner's words: pure functions that turn tool
//! kinds, raw units, swapper ids and rule paths into short plain sentences.
//! The record itself is never changed; the page keeps it behind "details".

/// A limit, by the rule name the policy engine reports, in plain words.
/// `None` for a rule this table does not know (the caller says "one of
/// your limits" rather than guessing).
pub fn rule_words(rule: &str) -> Option<&'static str> {
    let r = rule.trim().trim_start_matches("global.");
    let words = match r {
        "caps.per_tx" => "larger than your limit for one action",
        "caps.daily" | "caps.daily_deployment" => "over your daily limit",
        "caps.per_target" | "caps.per_target_daily" | "caps.per_target_daily.unevaluable" => {
            "more than your rules allow to one address"
        }
        "caps.per_token" => "more than your rules allow in one token",
        "caps.max_perp_leverage" | "caps.max_group_leverage" => {
            "more leverage than your rules allow"
        }
        "caps.exit_capacity_pct" => "it would be hard to get the money back out",
        "scope.allow_debt_positions" => "your rules don't allow borrowing",
        "scope.denied_position_ids" => "your rules leave this out",
        "cadence.hourly" | "cadence.max_actions_per_hour" => "too many actions this hour",
        "cadence.max_actions_per_day" => "too many actions today",
        "circuit_breaker" | "breaker" => "your loss limit paused new positions",
        "retry.requires_review" => "a retry needs you first",
        "facts.connection_behind" => "your network connection was behind the network",
        "facts.block_already_old" => "the network had moved on before Orbit checked",
        "core_quote.quote_undeclared" | "facts.reference" | "staleness.require_market_data" => {
            "prices couldn't be confirmed"
        }
        _ if r.starts_with("caps.") && r.contains("concentration") => "too much in one place",
        _ if r.starts_with("cadence.") => "too soon after the last action",
        _ => return None,
    };
    Some(words)
}

/// Where a limit lives on the owner page: the key the Rules page opens on (`nav_rule`) and the
/// row's label as the page shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RulePlace {
    pub key: &'static str,
    pub label: &'static str,
}

/// The Perp markets row (Rules, the Hyperliquid wallet's own limits).
pub const PERP_MARKETS: RulePlace = RulePlace {
    key: "perp-markets",
    label: "Perp markets",
};

/// Every place the Rules page opens on, by key; labels as `rulesModel.ts` / `RulesPage.tsx`
/// show them. The page's own list (`RULE_ROUTE_KEYS`) is kept equal by a test.
pub const RULE_PLACES: &[RulePlace] = &[
    RulePlace {
        key: "caps.per_tx",
        label: "Most it can put in one action",
    },
    RulePlace {
        key: "caps.daily_deployment",
        label: "Most it can put in per day",
    },
    RulePlace {
        key: "caps.per_token",
        label: "Limits for specific tokens",
    },
    RulePlace {
        key: "caps.per_target",
        label: "Most per transfer, by wallet",
    },
    RulePlace {
        key: "caps.per_target_daily",
        label: "Most per day, by wallet",
    },
    RulePlace {
        key: "caps.max_perp_leverage",
        label: "Most leverage when trading",
    },
    RulePlace {
        key: "caps.max_group_leverage",
        label: "Most borrowing in one protocol",
    },
    RulePlace {
        key: "caps.max_position_concentration_pct",
        label: "Most in a single position",
    },
    RulePlace {
        key: "caps.max_protocol_concentration_pct",
        label: "Most in a single protocol",
    },
    RulePlace {
        key: "caps.exit_capacity_pct",
        label: "Largest position vs. how fast it can exit",
    },
    RulePlace {
        key: "scope.allow_debt_positions",
        label: "Can borrow",
    },
    RulePlace {
        key: "scope.denied_position_ids",
        label: "Positions it may never touch",
    },
    RulePlace {
        key: "cadence.max_actions_per_hour",
        label: "Actions per hour",
    },
    RulePlace {
        key: "cadence.max_actions_per_day",
        label: "Actions per day",
    },
    PERP_MARKETS,
];

/// A place by its key; `None` for anything else, so no free text reaches a URL.
pub fn place_by_key(key: &str) -> Option<RulePlace> {
    RULE_PLACES.iter().copied().find(|p| p.key == key)
}

/// The Rules row of the limit that refused, by the rule name the policy engine reports. `None`
/// when no limit the owner can change refused: a reading that couldn't be checked, old prices,
/// the loss pause, and every rule this table does not know.
pub fn rule_place(rule: &str) -> Option<RulePlace> {
    let r = rule.trim().trim_start_matches("global.");
    let key = match r {
        "caps.per_tx" => "caps.per_tx",
        "caps.daily" | "caps.daily_deployment" => "caps.daily_deployment",
        "caps.per_token" => "caps.per_token",
        "caps.per_target" | "caps.per_target.unset" => "caps.per_target",
        "caps.per_target_daily" => "caps.per_target_daily",
        "caps.max_perp_leverage" => "caps.max_perp_leverage",
        "caps.max_group_leverage" => "caps.max_group_leverage",
        "caps.concentration" | "concentration" => "caps.max_position_concentration_pct",
        "caps.protocol_concentration" => "caps.max_protocol_concentration_pct",
        "feed.exit_capacity" | "caps.exit_capacity_pct" => "caps.exit_capacity_pct",
        "scope.allow_debt_positions" => "scope.allow_debt_positions",
        "scope.denied_position_ids" => "scope.denied_position_ids",
        "cadence.hourly" | "cadence.max_actions_per_hour" => "cadence.max_actions_per_hour",
        "cadence.daily" | "cadence.max_actions_per_day" => "cadence.max_actions_per_day",
        _ => return None,
    };
    place_by_key(key)
}

/// The place in words, on its own enough when no page can be opened.
pub fn place_words(p: RulePlace) -> String {
    format!("Rules on your Orbit page, {}", p.label)
}

/// "Stopped by your limits: …" for a refused action.
pub fn stopped_line(rule: Option<&str>) -> String {
    match rule.and_then(rule_words) {
        Some(words) => format!("Stopped by your limits: {words}"),
        None => "Stopped by your limits".to_string(),
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// A short title for an action from its kind and, for positions, the
/// library action name and its token (`deposit`, `USDC`).
pub fn action_title(kind: Option<&str>, action: Option<&str>, token: Option<&str>) -> String {
    let token = token
        .map(str::trim)
        .filter(|t| !t.is_empty() && !t.starts_with("0x") && !t.contains('_'));
    let with = |verb: &str| match token {
        Some(t) => format!("{verb} {t}"),
        None => verb.to_string(),
    };
    match kind.unwrap_or_default() {
        "swap" => "Swap".into(),
        "bridge" => "Move money to another network".into(),
        "gas_top_up" => "Gas top-up".into(),
        "guardian_funding" => "Gas for protection".into(),
        "gas_route" => "Gas sent to another network".into(),
        "gas_return" => "Leftover gas returned".into(),
        "guardian_pause" => "Paused on-chain".into(),
        "erc20_transfer" => with("Send"),
        "raw" => "Account change".into(),
        "manage_position" | "harvest" | "" => {
            let a = action.unwrap_or_default().to_ascii_lowercase();
            // (with a token, without one)
            let (verb, bare) = if a.contains("repay") {
                ("Repay", "Repay a loan")
            } else if a.contains("borrow") {
                ("Borrow", "Borrow")
            } else if a.contains("remove_collateral") || a.contains("withdraw_collateral") {
                ("Take back loan backing in", "Take back loan backing")
            } else if a.contains("collateral") {
                ("Add loan backing in", "Add loan backing")
            } else if a.contains("withdraw") || a.contains("redeem") || a.contains("exit") {
                ("Take out", "Take money out")
            } else if a.contains("deposit")
                || a.contains("supply")
                || a.contains("mint")
                || a.contains("stake")
            {
                ("Put in", "Put money in")
            } else if a.contains("claim") || a.contains("harvest") || a.contains("reward") {
                ("Collect rewards in", "Collect rewards")
            } else if a.contains("close") {
                ("Close a position in", "Close a position")
            } else if a.contains("open") {
                ("Open a position in", "Open a position")
            } else if a.starts_with("approve") {
                // An approval is said as what it lets
                // happen, never as the instruction's name.
                return match token.and_then(plan_of) {
                    Some("") => "Allow a plan payment".into(),
                    Some(plan) => format!("Allow payment for your {plan} plan"),
                    None => match token {
                        Some(t) => format!("Allow spending of {t}"),
                        None => "Allow a payment".into(),
                    },
                };
            } else if a.is_empty() {
                return "Action".into();
            } else {
                return match token {
                    Some(t) => format!("{} · {t}", capitalize(&a.replace('_', " "))),
                    None => capitalize(&a.replace('_', " ")),
                };
            };
            match token {
                Some(t) => format!("{verb} {t}"),
                None => bare.to_string(),
            }
        }
        other => capitalize(&other.replace('_', " ")),
    }
}

/// A Hyperliquid perp order's title from its stored call (the package's `place_limit_order`
/// action): a market order (`tif` 3, fills right away) is never called a limit order.
pub fn perp_order_title(action: &str, params: &serde_json::Value, coin: &str) -> Option<String> {
    if action != "place_limit_order" {
        return None;
    }
    let side = match params["is_buy"].as_bool() {
        Some(true) => "Buy",
        Some(false) => "Sell",
        None => return None,
    };
    let tif = params["tif"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| params["tif"].as_u64().map(|v| v.to_string()));
    let how = if tif.as_deref() == Some("3") {
        "market order"
    } else {
        "limit order"
    };
    let coin = coin.trim();
    let coin = if coin.is_empty() || coin.starts_with("0x") || coin.contains('_') {
        "perp"
    } else {
        coin
    };
    Some(format!("{side} {coin} · {how}"))
}

/// The plan an approval's label names ("Subscription — pro" → "Pro").
fn plan_of(token: &str) -> Option<&'static str> {
    let t = token.to_ascii_lowercase();
    if !t.starts_with("subscription") {
        return None;
    }
    if t.ends_with("pro") {
        Some("Pro")
    } else if t.ends_with("basic") {
        Some("Basic")
    } else {
        Some("")
    }
}

/// Activity's display label as recorded (`"deposit · USDC"`, `"Swap"`),
/// re-said through [`action_title`].
pub fn title_from_label(kind: Option<&str>, label: Option<&str>) -> String {
    let label = label.unwrap_or_default();
    match label.split_once(" · ") {
        // The identity label ("Harvest · claim_rewards", "Manage position ·
        // deposit") carries the action's name, not a token.
        Some((head, name))
            if head.eq_ignore_ascii_case("harvest")
                || head.eq_ignore_ascii_case("manage position") =>
        {
            action_title(kind.or(Some("manage_position")), Some(name.trim()), None)
        }
        Some((action, token)) => action_title(
            kind.or(Some("manage_position")),
            Some(&action.replace(' ', "_")),
            Some(token),
        ),
        None if kind.is_some() => action_title(kind, Some(&label.replace(' ', "_")), None),
        None if !label.is_empty() => capitalize(label),
        None => "Action".into(),
    }
}

/// Which signed limit an action is above and by how much, from the
/// policy's own reason. Falls back to the reason's plain words.
pub fn review_excess(reason: &str) -> String {
    // "notional 400 exceeds the review threshold 250 (veto window)"
    if let Some(rest) = reason.strip_prefix("notional ")
        && let Some((value, threshold)) = rest.split_once(" exceeds the review threshold ")
    {
        let limit = threshold.split_whitespace().next().unwrap_or_default();
        return excess_words(value.trim(), limit, "per action");
    }
    // "24h deployment would reach 900 (review threshold 800, …)"
    if let Some(rest) = reason.strip_prefix("24h deployment would reach ")
        && let Some((value, tail)) = rest.split_once(" (review threshold ")
    {
        let limit = tail.split([',', ')']).next().unwrap_or_default().trim();
        return excess_words(value.trim(), limit, "a day");
    }
    format!("{} ({reason})", review_why(reason))
}

fn excess_words(value: &str, limit: &str, per: &str) -> String {
    match (value.parse::<f64>(), limit.parse::<f64>()) {
        (Ok(v), Ok(l)) if v > l => format!(
            "your review line is ${limit} {per}; this is ${value}, ${} above it",
            trim_amount(v - l)
        ),
        _ => format!("your review line is ${limit} {per}; this is ${value}"),
    }
}

fn trim_amount(x: f64) -> String {
    let s = format!("{x:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn review_why(reason: &str) -> String {
    // "notional 400 exceeds the review threshold 250 (veto window)"
    if let Some(rest) = reason.strip_prefix("notional ")
        && let Some((_, threshold)) = rest.split_once(" exceeds the review threshold ")
    {
        let amount = threshold.split_whitespace().next().unwrap_or_default();
        return format!("Above your review line of ${amount} per action");
    }
    // "24h deployment would reach 900 (review threshold 800, …)"
    if reason.starts_with("24h deployment would reach ")
        && let Some((_, rest)) = reason.split_once("(review threshold ")
    {
        let amount = rest.split([',', ')']).next().unwrap_or_default().trim();
        return format!("Above your review line of ${amount} a day");
    }
    let lower = reason.to_ascii_lowercase();
    if lower.contains("retry") {
        return "It retries something that didn't finish".into();
    }
    if lower.contains("risk") || lower.contains("fresh") {
        return "Something changed since your agent checked it".into();
    }
    "Your rules ask you first".into()
}

/// The amount half of a swap title: `"300 USDC"`.
pub fn swap_title(input: Option<String>, output_symbol: Option<String>) -> String {
    match (input, output_symbol) {
        (Some(i), Some(o)) => format!("Swap {i} for {o}"),
        (Some(i), None) => format!("Swap {i}"),
        (None, Some(o)) => format!("Swap into {o}"),
        (None, None) => "Swap".into(),
    }
}

#[cfg(test)]
#[path = "plain_words_tests.rs"]
mod tests;
