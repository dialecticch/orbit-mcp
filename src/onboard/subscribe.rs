//! Spoken subscription quote and the consent receipt before Safe USDC spend.
//!
//! Before any Safe subscription approval: list requested packages with
//! price, period, token, and spender, then ask to confirm. This IS a
//! consent gate (unlike x402 mint `say_before`). Amounts come from signed
//! catalog tiers, verified against an independent curator identity pin.

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};

/// Supported subscription billing hub; execution packages may target other chains.
pub const HUB_CHAIN_ID: u64 = 8453;

/// Base USDC (measured).
pub const USDC: Address = alloy::primitives::address!("0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotedTier {
    pub package_id: String,
    pub tier_id: String,
    pub amount_raw: String,
    pub amount_human: String,
    pub period_s: u64,
    pub token: String,
    pub token_symbol: String,
    pub spender: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscribeConfirm {
    pub confirmed: bool,
    pub tier: String,
    pub recorded_unix: i64,
}

pub fn path(state_dir: &std::path::Path) -> std::path::PathBuf {
    state_dir.join("onboarding-subscribe.json")
}

pub fn load(state_dir: &std::path::Path) -> Option<SubscribeConfirm> {
    let raw = std::fs::read_to_string(path(state_dir)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn is_confirmed(state_dir: &std::path::Path) -> bool {
    let _ = state_dir;
    false // Legacy instance-wide receipts are audit-only, never spending consent.
}

pub fn record(state_dir: &std::path::Path, c: &SubscribeConfirm) -> std::io::Result<()> {
    std::fs::write(path(state_dir), serde_json::to_vec_pretty(c)?)
}

/// A tier's optional `perks`: the curator's benefit lines, signed with the catalog (the envelope
/// signature covers the whole tier object) and kept outside `terms`. Valid is 1 to 5 non-empty
/// single-line strings of at most 120 characters, returned verbatim and in order. Anything
/// else is `None` and leaves the catalog (prices, quotes) unaffected.
pub fn tier_perks(tier: &serde_json::Value) -> Option<Vec<String>> {
    let list = tier.get("perks")?.as_array()?;
    if !(1..=5).contains(&list.len()) {
        return None;
    }
    list.iter()
        .map(|p| {
            let s = p.as_str()?;
            (!s.trim().is_empty() && s.chars().count() <= 120 && !s.chars().any(char::is_control))
                .then(|| s.to_string())
        })
        .collect()
}

/// Resolve signed catalog terms at the current collection timestamp.
pub fn quote_catalog(
    index: &serde_json::Value,
    want: &str,
    timestamp: u64,
) -> Result<Vec<QuotedTier>, String> {
    let tiers = index["tiers"]
        .as_array()
        .ok_or("signed catalog has no tiers")?;
    let mut ids = std::collections::BTreeSet::new();
    let mut quotes = Vec::new();
    for tier in tiers {
        let id = tier["id"].as_str().ok_or("tier has no id")?;
        let rank = match id {
            "free" => 0,
            "basic" => 1,
            "pro" => 2,
            _ => return Err("unsupported tier".into()),
        };
        if !ids.insert(id) || tier["rank"].as_u64() != Some(rank) {
            return Err("duplicate tier or invalid rank".into());
        }
        if id == "free" {
            continue;
        }
        let token: Address = tier["currency"]
            .as_str()
            .ok_or("missing tier currency")?
            .parse()
            .map_err(|_| "invalid tier currency")?;
        if tier["hub_chain"].as_u64() != Some(HUB_CHAIN_ID)
            || tier["decimals"].as_u64() != Some(6)
            || token != USDC
        {
            return Err("subscription quotes currently require Base USDC with six decimals".into());
        }
        let terms = tier["terms"]
            .as_array()
            .filter(|t| !t.is_empty())
            .ok_or("missing tier terms")?;
        let mut previous = None;
        let mut active = None;
        for term in terms {
            let from = term["from_ts"].as_u64().ok_or("invalid terms timestamp")?;
            if previous.is_none() && from != 0 || previous.is_some_and(|p| from <= p) {
                return Err("terms must start at zero and increase strictly".into());
            }
            previous = Some(from);
            let spender: Address = term["receiver"]
                .as_str()
                .ok_or("missing receiver")?
                .parse()
                .map_err(|_| "invalid receiver")?;
            // Basic and Pro may share one receiver Safe: the tier is named explicitly at
            // collection (check_now's `tier`) and every approval is pinned to its own exact
            // amount, so a shared receiver is not ambiguous.
            if spender == Address::ZERO {
                return Err("invalid tier receiver".into());
            }
            let amount = term["amount"].as_str().ok_or("missing decimal amount")?;
            let (whole, fraction) = amount.split_once('.').unwrap_or((amount, ""));
            if whole.is_empty()
                || !whole.bytes().all(|b| b.is_ascii_digit())
                || fraction.len() > 6
                || !fraction.bytes().all(|b| b.is_ascii_digit())
            {
                return Err("amount must be exact nonnegative USDC decimal units".into());
            }
            let raw = format!("{whole}{fraction:0<6}")
                .parse::<alloy::primitives::U256>()
                .map_err(|_| "amount exceeds uint256")?;
            let period = term["period_s"]
                .as_u64()
                .filter(|p| *p > 0)
                .ok_or("invalid payment period")?;
            term["grace_s"].as_u64().ok_or("invalid grace period")?;
            if raw.is_zero() {
                return Err("paid tier amount is zero".into());
            }
            if from <= timestamp {
                active = Some(QuotedTier {
                    package_id: format!(
                        "{}/subscription",
                        index["curator"]["id"].as_str().unwrap_or("")
                    ),
                    tier_id: id.into(),
                    amount_raw: raw.to_string(),
                    amount_human: amount.into(),
                    period_s: period,
                    token: token.to_checksum(None),
                    token_symbol: "USDC".into(),
                    spender: spender.to_checksum(None),
                    source: "signed_catalog".into(),
                });
            }
        }
        if want.is_empty() || want == id {
            quotes.push(active.ok_or("no active tier terms")?);
        }
    }
    if !["free", "basic", "pro"].iter().all(|id| ids.contains(id)) {
        return Err("catalog must declare free, basic and pro".into());
    }
    Ok(quotes)
}

pub fn present_next() -> &'static str {
    "PAID UPGRADE — not first sitting. present_subscription_quote names every \
     requested package with price, frequency, token and spender. Then \
     confirm_subscription. This is a consent gate — do not approve Safe USDC \
     and do not call check_now until the human confirms. Do not invent amounts. \
     Resume from get_onboarding_status.paid_plan.next whenever they ask to \
     upgrade; do not start this rail because the free working kit finished."
}

pub fn confirm_next() -> &'static str {
    "After the human confirms, confirm_subscription with the tier and exact payment reference returned by present_subscription_quote. After that, \
     execute the signed basic-ops approval for exactly one period (do not \
     re-approve if the allowance is already on-chain), then check_now with the same safe, tier and payment reference. \
     Approval is not payment."
}

/// After spoken confirm: collect one period, then paid install. The plan
/// named in the words to relay is the one being bought (`tier`); a tier
/// Orbit doesn't know is "Your plan", never another plan's name.
pub fn collect_next(tier: &str) -> String {
    let plan = match tier.trim().to_ascii_lowercase().as_str() {
        "basic" => "Basic",
        "pro" => "Pro",
        _ => "Your plan",
    };
    format!(
        "if the Pro (or Basic) USDC approval is already on-chain, do not re-approve \
     — call check_now with the explicitly confirmed Base safe, tier and payment reference. Otherwise execute the signed \
     basic-ops approval for exactly one period, then check_now with that same reference. Approval \
     is not payment. An empty body does not collect. Read collect.outcome \
     (do not treat HTTP 200 as paid). Relay collect.outcome in the user's words: \
     pulled = \"{plan} is active\", not_collected = \"Not collected yet; your \
     approval stays valid and nothing is charged\", pending = \"Payment sent, confirming\". \
     Never say \"sent\" before check_now reports the curator accepted the request. \
     Then get_billing_status, then install_package paid packages, then \
     propose_global_mandate. Do not skip check_now. Do not install paid packages \
     before collect."
    )
}

/// Bookmark for a later sitting. Not the first-sitting `next`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PaidStep {
    Quote,
    Collect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaidNext {
    pub step: PaidStep,
    pub next: String,
}

pub fn paid_next(confirmed: bool) -> PaidNext {
    if !confirmed {
        PaidNext {
            step: PaidStep::Quote,
            next: present_next().to_string(),
        }
    } else {
        PaidNext {
            step: PaidStep::Collect,
            next: collect_next(""),
        }
    }
}

pub fn resume_when() -> &'static str {
    "the human asks to upgrade to Basic or Pro (paid yield/borrow). Do not \
     start this rail during free onboarding or because the working kit finished."
}

/// Always-on resume picture. Follow `next` only when [`resume_when`].
pub fn picture(state_dir: &std::path::Path) -> serde_json::Value {
    picture_for_safe(state_dir, None)
}

pub fn picture_for_safe(state_dir: &std::path::Path, safe: Option<Address>) -> serde_json::Value {
    // This legacy address-only overview cannot establish exact payer/module
    // identity. Preserve recovery evidence but never promote its global receipt
    // into permission to approve or collect. Scoped quote responses own consent.
    let n = paid_next(false);
    for tier in ["basic", "pro"] {
        match super::paid_progress::summary(state_dir, safe, tier, 0) {
            Ok(Some(mut progress)) => {
                progress["kind"] = serde_json::json!("upgrade");
                progress["not_part_of_first_sitting"] = serde_json::json!(true);
                progress["confirmed"] = serde_json::json!(false);
                progress["tier"] = serde_json::json!(tier);
                progress["resume_when"] = serde_json::json!(resume_when());
                return progress;
            }
            Err(e) => {
                return serde_json::json!({"kind":"upgrade","step":"verify_payment","next":e,"not_part_of_first_sitting":true});
            }
            _ => {}
        }
    }
    serde_json::json!({
        "kind": "upgrade",
        "not_part_of_first_sitting": true,
        "resume_when": resume_when(),
        "confirmed": false,
        "tier": serde_json::Value::Null,
        "step": n.step,
        "next": n.next,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words to relay after the payment name the plan that was bought.
    #[test]
    fn the_collect_next_names_the_plan_bought() {
        assert!(collect_next("pro").contains("pulled = \"Pro is active\""));
        assert!(collect_next(" Pro ").contains("\"Pro is active\""));
        assert!(collect_next("basic").contains("pulled = \"Basic is active\""));
        // No end date is put in the agent's mouth: the status line has the one to say.
        assert!(!collect_next("pro").contains("until"));
        assert!(!collect_next("pro").contains("Basic is active"));
        // A tier Orbit doesn't know is never called by another plan's name.
        for unknown in ["", "gold"] {
            let next = collect_next(unknown);
            assert!(next.contains("\"Your plan is active\""), "{next}");
            assert!(!next.contains("Basic is active") && !next.contains("Pro is active"));
        }
        assert_eq!(paid_next(true).next, collect_next(""));
    }

    fn pricing() -> serde_json::Value {
        serde_json::json!({"curator":{"id":"test"},"tiers":[
            {"id":"free","rank":0},
            {"id":"basic","rank":1,"hub_chain":8453,"currency":USDC,"decimals":6,"terms":[{"from_ts":0,"receiver":alloy::primitives::address!("0x4f9503ca72a22785832fef0ecc91e8c77770a388"),"amount":"0.0020","period_s":120,"grace_s":30},{"from_ts":100,"receiver":alloy::primitives::address!("0x4f9503ca72a22785832fef0ecc91e8c77770a388"),"amount":"0.003001","period_s":240,"grace_s":60}]},
            {"id":"pro","rank":2,"hub_chain":8453,"currency":USDC,"decimals":6,"terms":[{"from_ts":0,"receiver":alloy::primitives::address!("0x542fb86d43a18455578001293f01c8ac22b28463"),"amount":"0.0040","period_s":120,"grace_s":30}]}
        ]})
    }

    #[test]
    fn catalog_quote_selects_active_terms_and_exact_decimal_amount() {
        let p = pricing();
        let before = quote_catalog(&p, "basic", 99).unwrap();
        assert_eq!(before[0].amount_raw, "2000");
        assert_eq!(before[0].period_s, 120);
        let at = quote_catalog(&p, "basic", 100).unwrap();
        assert_eq!(at[0].amount_raw, "3001");
        assert_eq!(at[0].amount_human, "0.003001");
        assert_eq!(at[0].period_s, 240);
        assert_eq!(at[0].source, "signed_catalog");
        assert_eq!(quote_catalog(&p, "pro", 100).unwrap()[0].amount_raw, "4000");
    }

    #[test]
    fn catalog_quote_refuses_ambiguous_or_unrepresentable_terms() {
        let p = pricing();
        for (pointer, value) in [
            ("/tiers/1/terms/0/amount", serde_json::json!("0.0000001")),
            ("/tiers/1/terms/0/amount", serde_json::json!("-1")),
            ("/tiers/1/terms/0/amount", serde_json::json!("1e2")),
            ("/tiers/1/terms/0/amount", serde_json::json!("0")),
            ("/tiers/1/terms/0/from_ts", serde_json::json!(1)),
            ("/tiers/1/terms/1/from_ts", serde_json::json!(0)),
            ("/tiers/1/terms/0/period_s", serde_json::json!(0)),
            (
                "/tiers/1/terms/0/receiver",
                serde_json::json!(Address::ZERO),
            ),
            ("/tiers/1/rank", serde_json::json!(2)),
            ("/tiers/1/hub_chain", serde_json::json!(1)),
            ("/tiers/1/decimals", serde_json::json!(18)),
            ("/tiers/2/id", serde_json::json!("basic")),
        ] {
            let mut invalid = p.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            assert!(quote_catalog(&invalid, "basic", 50).is_err(), "{pointer}");
        }
    }

    /// `perks` sits outside `terms`; a catalog with or without it quotes the same, and an
    /// invalid list never fails the catalog.
    #[test]
    fn perks_never_change_or_fail_a_quote() {
        let plain = quote_catalog(&pricing(), "", 50).unwrap();
        let mut with = pricing();
        with["tiers"][1]["perks"] = serde_json::json!(["Yield packages", "Swap fee 0.05%"]);
        with["tiers"][2]["perks"] = serde_json::json!([1, ""]);
        with["tiers"][0]["perks"] = serde_json::json!("not a list");
        assert_eq!(quote_catalog(&with, "", 50).unwrap(), plain);
    }

    /// 1 to 5 non-empty strings of at most 120 characters, kept verbatim and in order;
    /// anything else drops the whole list.
    #[test]
    fn tier_perks_keep_a_valid_list_verbatim_and_drop_any_other() {
        let t = |v: serde_json::Value| serde_json::json!({"id":"pro","perks":v});
        assert_eq!(
            tier_perks(&t(serde_json::json!(["Borrow packages", "Swap fee 0.00%"]))),
            Some(vec![
                "Borrow packages".to_string(),
                "Swap fee 0.00%".to_string()
            ])
        );
        assert_eq!(tier_perks(&serde_json::json!({"id":"pro"})), None);
        assert_eq!(
            tier_perks(&t(serde_json::json!(["é".repeat(120)]))).map(|p| p.len()),
            Some(1),
            "120 characters, not bytes"
        );
        for bad in [
            serde_json::json!([]),
            serde_json::json!(["a", "b", "c", "d", "e", "f"]),
            serde_json::json!(["ok", ""]),
            serde_json::json!(["ok", "   "]),
            serde_json::json!(["ok", 5]),
            serde_json::json!(["x".repeat(121)]),
            serde_json::json!(["two\nlines"]),
            serde_json::json!("Swap fee 0.05%"),
            serde_json::json!(null),
            serde_json::json!({"a":"b"}),
        ] {
            assert_eq!(tier_perks(&t(bad.clone())), None, "{bad}");
        }
    }

    #[test]
    fn basic_and_pro_may_share_one_receiver() {
        let mut p = pricing();
        let pro = p.pointer("/tiers/2/terms/0/receiver").unwrap().clone();
        *p.pointer_mut("/tiers/1/terms/0/receiver").unwrap() = pro.clone();
        let basic = quote_catalog(&p, "basic", 50).unwrap();
        let pro_q = quote_catalog(&p, "pro", 50).unwrap();
        assert_eq!(basic[0].spender, pro_q[0].spender);
        assert_ne!(
            basic[0].amount_raw, pro_q[0].amount_raw,
            "each tier keeps its own amount"
        );
    }

    #[test]
    fn confirm_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_confirmed(dir.path()));
        record(
            dir.path(),
            &SubscribeConfirm {
                confirmed: true,
                tier: "pro".into(),
                recorded_unix: 1,
            },
        )
        .unwrap();
        assert!(!is_confirmed(dir.path()));
        assert_eq!(load(dir.path()).unwrap().tier, "pro");
        let pic = picture(dir.path());
        assert_eq!(pic["kind"], "upgrade");
        assert_eq!(pic["not_part_of_first_sitting"], true);
        assert_eq!(pic["confirmed"], false);
        assert_eq!(pic["step"], "quote");
        assert!(
            pic["next"].as_str().unwrap().contains("check_now"),
            "{}",
            pic["next"]
        );
    }

    #[test]
    fn unpaid_picture_starts_at_quote_and_says_wait_until_they_ask() {
        let dir = tempfile::tempdir().unwrap();
        let pic = picture(dir.path());
        assert_eq!(pic["confirmed"], false);
        assert_eq!(pic["step"], "quote");
        assert!(
            pic["resume_when"]
                .as_str()
                .unwrap()
                .contains("asks to upgrade"),
            "{}",
            pic["resume_when"]
        );
        assert!(present_next().contains("not first sitting"));
    }
}
