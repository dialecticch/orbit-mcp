//! The Rules and Billing pages' reads, in the
//! owner's words. Pure shaping; the facts are gathered by the Service
//! (`tools::owner_rules`) and the billing status the agent's tool reads.
//!
//! Plain words only: no package ids, addresses, hashes or tool names reach
//! the page from here.
use serde_json::{Value, json};

/// What the owner sees for the wait between trades.
pub fn wait_words(seconds: Option<u64>) -> Option<String> {
    let s = seconds?;
    Some(match s {
        0 => "No wait".to_string(),
        s if s % 3600 == 0 => plural(s / 3600, "hour"),
        s if s % 60 == 0 => plural(s / 60, "minute"),
        s => plural(s, "second"),
    })
}

fn plural(n: u64, unit: &str) -> String {
    if n == 1 {
        format!("1 {unit}")
    } else {
        format!("{n} {unit}s")
    }
}

/// A package by what it's for: its own name, and its purpose in a few
/// words when its kind says one.
pub fn purpose_of(strategy_type: Option<&str>) -> Option<&'static str> {
    Some(match strategy_type? {
        "yield" => "Earns yield",
        "starter" => "The basics: swaps and prices",
        "lending" | "borrow" | "borrowing" => "Borrowing",
        "perps" | "perp" | "trading" => "Trading",
        "subscription" | "billing" => "Pays your plan",
        "gas" | "gas_top_up" => "Keeps gas topped up",
        "transfers" | "erc20_transfers" => "Token transfers",
        "feeds" | "prices" => "Prices",
        "stocks" | "tokenized_stocks" => "Tokenized stocks",
        _ => return None,
    })
}

pub struct UsedPackage<'a> {
    pub name: &'a str,
    pub strategy_type: Option<&'a str>,
}

pub fn uses(packages: &[UsedPackage<'_>]) -> Vec<Value> {
    packages
        .iter()
        .map(|p| json!({"name": p.name, "purpose": purpose_of(p.strategy_type)}))
        .collect()
}

/// One line per pending change, in words.
pub fn pending_line(
    intent: &crate::owner::checkout_drafts::Intent,
    names: &dyn Fn(&str) -> String,
) -> String {
    use crate::owner::checkout_drafts::Intent;
    let list = |ids: &[String]| {
        ids.iter()
            .map(|id| names(id))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match intent {
        Intent::PermissionRoot {
            gas_top_up_revision: _,
            erc20_allowlist_revision: _,
            package_ids,
            perp_market_revision: _,
            module_cooldown_seconds: _,
            remove_package_ids,
            update,
            confirm_positions_with_value: _,
            confirm_changed_positions: _,
        } => {
            // Name each part plainly; a removal is never "an update".
            let mut parts = Vec::new();
            if !package_ids.is_empty() {
                parts.push(if *update == Some(true) {
                    format!("Update {} for your agent", list(package_ids))
                } else {
                    format!("Let your agent use {}", list(package_ids))
                });
            }
            if let Some(removed) = remove_package_ids.as_deref().filter(|r| !r.is_empty()) {
                parts.push(format!("Stop your agent using {}", list(removed)));
            }
            if parts.is_empty() {
                "Update what your agent may do".to_string()
            } else {
                parts.join(". ")
            }
        }
        Intent::Subscription { tier, .. } => format!("Your {} plan", tier_words(tier)),
        Intent::ModuleControl { .. } => "A safety setting on your Safe".to_string(),
        #[allow(unreachable_patterns)]
        _ => "A change to your Safe".to_string(),
    }
}

pub fn tier_words(tier: &str) -> &'static str {
    match tier {
        "pro" => "Pro",
        "basic" => "Basic",
        "free" => "Free",
        _ => "current",
    }
}

/// The perp markets line.
pub fn perp_words(draft: Option<&crate::perp_markets::Draft>) -> Value {
    match draft {
        None => json!({"state": "none", "markets": []}),
        Some(d) if d.skipped => json!({"state": "skipped", "markets": []}),
        Some(d) => json!({
            "state": if d.confirmed_revision.is_some() { "chosen" } else { "draft" },
            "markets": d.markets.iter().map(|m| m.market.name.clone()).collect::<Vec<_>>(),
        }),
    }
}

/// Billing in the owner's words, from one `get_billing_status` answer: the
/// plan, when its next payment is due (the end of the period paid for; no
/// later date is ever shown), automatic renewal, and the one status line. The
/// first curator that reports a plan is the one shown (the Base Safe pays).
/// `last_payment_at` is when the curator last took a payment, so the page never
/// depends on how far back its Activity rows go.
pub fn billing(status: &Value, notices: &[Value]) -> Value {
    let entry = plan_entry(status);
    let renewal_on = entry
        .and_then(|e| e["renewal"]["auto_renew"].as_object())
        .is_some();
    // The notices and the toggle read one source. With renewal
    // on, a saved "renewal isn't turned on" notice is stale: not shown. The
    // cause is for this check only, never words for the page.
    let notices: Vec<Value> = notices
        .iter()
        .filter(|n| !(renewal_on && n["cause"] == "no_consent"))
        .map(|n| {
            let mut n = n.clone();
            if let Some(o) = n.as_object_mut() {
                o.remove("cause");
            }
            n
        })
        .collect();
    let plan = entry.map(|e| &e["plan"]);
    let state = plan
        .and_then(|p| p["status"].as_str())
        .unwrap_or("not_read");
    let tier = plan.and_then(|p| p["tier"].as_str());
    let auto = entry.and_then(|e| e["renewal"]["auto_renew"].as_object());
    let mut out = json!({
        "plan": tier.map(tier_words).unwrap_or(match state {
            "free" | "not_this_safe" => "Free",
            "granted" => "Included",
            _ => "Not confirmed yet",
        }),
        "state": state,
        "state_words": if state == "granted" && plan.and_then(|p| p["grant_source"].as_str()) == Some("access_code") {
            "From your access code"
        } else {
            state_words(state)
        },
        "next_payment_due": plan.and_then(|p| p["next_payment_due"].as_str()),
        "auto_renew": match auto {
            Some(a) => {
                let tier = a.get("tier").and_then(Value::as_str).map(tier_words).unwrap_or("current");
                let words = match a.get("max_price_per_period").and_then(Value::as_str) {
                    Some(cap) => format!("On: your {tier} plan renews by itself, up to {cap} USDC a period."),
                    None => format!("On: your {tier} plan renews by itself."),
                };
                json!({"on": true, "words": words})
            }
            None => json!({"on": false, "words": "Off: you approve each renewal."}),
        },
        "status_line": entry
            .and_then(|e| e["status_line"].as_str())
            .or_else(|| status["status_line"].as_str()),
        "notices": notices,
    });
    // Only when a grant is on and a paid tier ended.
    if let Some(t) = plan.and_then(|p| p["ended_paid_tier"].as_str()) {
        out["ended_paid_tier"] = json!(t);
    }
    out["last_collection"] = entry.map(last_collection).unwrap_or(Value::Null);
    out["last_payment_at"] = json!(entry.and_then(last_payment_at));
    out
}

/// When the curator last took a payment for this plan, as it reported it: the
/// newest `last_payment_at` over the plan's layers. None when no layer has one.
fn last_payment_at(entry: &Value) -> Option<&str> {
    entry["billing"]["layers"]
        .as_array()?
        .iter()
        .filter_map(|l| l["last_payment_at"].as_str())
        .filter(|t| !t.is_empty())
        .max()
}

/// The curator's last collection attempt when it took nothing: its outcome
/// as the curator reported it (anything other than a short balance, a refusal
/// or a payment not yet due reads as `failed`), the amount it tried in USDC,
/// and the Safe's balance from the last funds check. Null when nothing was
/// attempted or the payment was taken. Data only; the page owns the words.
fn last_collection(entry: &Value) -> Value {
    let collect = &entry["collect"];
    let Some(outcome) = collect["outcome"].as_str() else {
        return Value::Null;
    };
    if outcome == "pulled" {
        return Value::Null;
    }
    let outcome = match outcome {
        "balance_insufficient" | "refused" | "not_due" => outcome,
        _ => "failed",
    };
    let amount = collect["amount"]
        .as_str()
        .and_then(|a| alloy::primitives::U256::from_str_radix(a, 10).ok())
        .map(crate::onboard::paid_progress::usdc_text);
    json!({
        "at": collect["at"].as_str(),
        "outcome": outcome,
        "amount": amount,
        "balance": entry["renewal_funds"]["balance"].as_str(),
    })
}

/// The curator entry the billing read shows: the first that reports a plan.
fn plan_entry(status: &Value) -> Option<&Value> {
    let curators: Vec<&Value> = status["curators"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    curators
        .iter()
        .find(|c| c["plan"]["tier"].is_string())
        .or_else(|| curators.first())
        .copied()
}

/// `get_plans.current`, from the same billing read and the same
/// words as [`billing`]: the tier id (`null` when the read has none), the
/// plan state, its next payment date and automatic renewal.
pub fn current_plan(status: &Value) -> Value {
    let words = billing(status, &[]);
    let tier = plan_entry(status)
        .and_then(|e| e["plan"]["tier"].as_str())
        .filter(|t| matches!(*t, "free" | "basic" | "pro"));
    let mut out = json!({
        "tier": tier,
        "state": words["state"],
        "state_words": words["state_words"],
        "next_payment_due": words["next_payment_due"],
        "auto_renew": words["auto_renew"],
    });
    if let Some(t) = words.get("ended_paid_tier") {
        out["ended_paid_tier"] = t.clone();
    }
    out
}

pub fn state_words(state: &str) -> &'static str {
    match state {
        "current" => "Paid and active",
        "due" => "A payment is due",
        "ended" => "Ended",
        "activating" => "Payment received, turning on",
        "unconfirmed" => "Not confirmed yet",
        "granted" => "Included for you",
        "free" | "not_this_safe" => "Free plan",
        _ => "Couldn't be read just now",
    }
}

#[cfg(test)]
#[path = "rules_read_tests.rs"]
mod tests;
