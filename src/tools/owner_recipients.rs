//! Who the Safe can send money to, and how much each send may move.
//! Read only; behind `GET /api/owner/recipients?safe=`.
//!
//! Each row has `per_transfer` and `per_day`, each `{amount, unit, kind}` or null:
//! - `unit` is `"accounting"` (the mandate's accounting currency, as its caps are
//!   written) or `"native"` (the network's coin, decimal, symbol in `symbol`).
//! - `kind` is `"enforced"` when a limit is checked for THIS recipient,
//!   `"general"` when only the Safe-wide limit applies, `"none"` when nothing
//!   limits the amount (no governing mandate; `amount` is null then).
//!
//! The mapping:
//! - A transfer destination the owner added (`source: "transfer_destination"`):
//!   - `per_transfer` is enforced: the smaller of the mandate's `per_target` entry
//!     for that address and `per_tx`, because both are checked on every send.
//!   - With no `per_target` entry the send is refused at execution. The row says
//!     so with `per_transfer: {amount: "0.00", kind: "enforced"}` and
//!     `refused: "no_cap"`. The page words that state itself; this read carries
//!     no sentence for it.
//!   - `per_day` is enforced when the mandate sets `per_target_daily` for the
//!     address, otherwise general: the Safe-wide `daily_deployment`, which counts
//!     these sends too.
//! - A Gas Top Up recipient (`source: "gas_top_up"`): `per_transfer` is enforced,
//!   the fixed native amount the Safe's live permission sends, read from the
//!   chain. Listed only when that permission is confirmed on-chain;
//!   `gas_top_up` says `"confirmed"`, `"not_installed"` or `"unknown"`.
//!   `per_day` is null: the package's own wait between two top-ups bounds it.
//! - Other packages' receivers (subscription payees, protocol contracts) are not
//!   listed: their manifests name no amount per recipient, so the Safe-wide
//!   `per_tx` / `daily_deployment` is all there is to show (`general` at the top).
use super::Service;
use crate::policy::mandate::{Caps, parse_amount};
use serde_json::{Value, json};

/// A limit row. `amount` None only with kind "none".
fn limit(amount: Option<String>, unit: &str, kind: &str) -> Value {
    json!({"amount": amount, "unit": unit, "kind": kind})
}

fn text(s: &str) -> Option<String> {
    (!s.trim().is_empty()).then(|| s.trim().to_string())
}

fn lookup(map: &std::collections::BTreeMap<String, String>, key: &str) -> Option<String> {
    map.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .and_then(|(_, v)| text(v))
}

/// The smaller of two accounting amounts; an unparsable one never wins.
fn smaller(a: String, b: Option<String>) -> String {
    let Some(b) = b else { return a };
    match (parse_amount(&a, 18), parse_amount(&b, 18)) {
        (Ok(x), Ok(y)) if y < x => b,
        (Err(_), Ok(_)) => b,
        _ => a,
    }
}

/// The limits on sends to an owner-added destination, under `caps` (None: no
/// governing mandate).
pub(crate) fn destination_limits(caps: Option<&Caps>, recipient: &str) -> Value {
    let Some(caps) = caps else {
        return json!({
            "per_transfer": limit(None, "accounting", "none"),
            "per_day": limit(None, "accounting", "none"),
        });
    };
    let per_day = match lookup(&caps.per_target_daily, recipient) {
        Some(a) => limit(Some(a), "accounting", "enforced"),
        None => match text(&caps.daily_deployment) {
            Some(a) => limit(Some(a), "accounting", "general"),
            None => limit(None, "accounting", "none"),
        },
    };
    // An entry the engine cannot read refuses every send; never show it as a limit.
    let unreadable =
        |a: &Option<String>| a.as_deref().is_some_and(|a| parse_amount(a, 18).is_err());
    let cap = lookup(&caps.per_target, recipient);
    if unreadable(&cap) || unreadable(&lookup(&caps.per_target_daily, recipient)) {
        return json!({
            "per_transfer": limit(Some("0.00".into()), "accounting", "enforced"),
            "per_day": limit(Some("0.00".into()), "accounting", "enforced"),
            "refused": "unreadable_cap",
        });
    }
    match cap {
        Some(cap) => json!({
            "per_transfer": limit(Some(smaller(cap, text(&caps.per_tx))), "accounting", "enforced"),
            "per_day": per_day,
        }),
        None => json!({
            "per_transfer": limit(Some("0.00".into()), "accounting", "enforced"),
            "per_day": per_day,
            "refused": "no_cap",
        }),
    }
}

/// Base units of the native coin (18 decimals on every network Orbit supports)
/// as a plain decimal.
fn native_decimal(base: &str) -> Option<String> {
    let v: alloy::primitives::U256 = base.parse().ok()?;
    let s = alloy::primitives::utils::format_units(v, 18).ok()?;
    let s = s.trim_end_matches('0').trim_end_matches('.');
    Some(if s.is_empty() {
        "0".into()
    } else {
        s.to_string()
    })
}

/// The Gas Top Up rows from a `get_gas_top_up` read, and its state.
pub(crate) fn gas_rows(status: &Value, symbol: &str) -> (Vec<Value>, &'static str) {
    if status["package_status"] != "installed" {
        return (Vec::new(), "not_installed");
    }
    let permission = &status["active_permission"];
    if !status["active_verified"].as_bool().unwrap_or(false)
        || permission["status"] != "permission_available"
    {
        return (Vec::new(), "unknown");
    }
    let role = |address: &str| {
        ["operator", "guardian"].into_iter().find(|r| {
            status[format!("{r}_address")]
                .as_str()
                .is_some_and(|a| a.eq_ignore_ascii_case(address))
        })
    };
    let rows = permission["permissions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let address = p["recipient"].as_str()?;
            let amount = native_decimal(p["amount_base_units"].as_str()?)?;
            Some(json!({
                "address": address,
                "label": null,
                "role": role(address),
                "source": "gas_top_up",
                "token": null,
                "symbol": symbol,
                "per_transfer": limit(Some(amount), "native", "enforced"),
                "per_day": null,
            }))
        })
        .collect();
    (rows, "confirmed")
}

impl Service {
    /// Every recipient of the configured Safe `machine`, with its limits.
    pub(crate) async fn owner_recipients(&self, machine: &str) -> Result<Value, String> {
        let settings = self.settings();
        let cfg = settings
            .machines
            .get(machine)
            .filter(|c| !c.safe.is_zero())
            .ok_or("This Safe isn't set up yet.")?;
        let chain = crate::kit_chain::canonicalize(&cfg.chain);
        let symbol = crate::kit_chain::network_by_key(&chain)
            .map(|k| k.native_symbol)
            .unwrap_or("");
        let ctx = self.pipeline();
        let mode = crate::pipeline::operating_mode_for(&ctx, machine);
        let mandate = crate::pipeline::governing_mandate(&ctx, machine, &mode).map(|(m, _)| m);
        let caps = mandate.as_ref().map(|m| &m.caps);
        let mut rows: Vec<Value> = self
            .owner_targets()
            .list(machine)
            .unwrap_or_default()
            .into_iter()
            .filter(|t| t.safe.parse::<alloy::primitives::Address>().ok() == Some(cfg.safe))
            .map(|t| {
                let address = t.recipient.to_checksum(None);
                let mut row = destination_limits(caps, &address);
                row["address"] = json!(address);
                row["label"] = json!(t.label);
                row["role"] = Value::Null;
                row["source"] = json!("transfer_destination");
                row["token"] = json!(t.token.map(|a| a.to_checksum(None)));
                row
            })
            .collect();
        let gas = match self.gas_status(&chain, Some(machine)).await {
            Ok(r) => r
                .content
                .first()
                .and_then(|c| c.as_text().map(|t| t.text.clone()))
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .map(|status| gas_rows(&status, symbol))
                .unwrap_or((Vec::new(), "unknown")),
            Err(_) => (Vec::new(), "unknown"),
        };
        rows.extend(gas.0);
        Ok(json!({
            "safe": machine,
            "network": crate::kit_chain::display_name(&chain),
            "general": {
                "per_transfer": caps.and_then(|c| text(&c.per_tx)),
                "per_day": caps.and_then(|c| text(&c.daily_deployment)),
                "unit": "accounting",
            },
            "recipients": rows,
            "gas_top_up": gas.1,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: &str = "0x00000000000000000000000000000000000000A1";

    fn caps(per_target: &[(&str, &str)], daily: &[(&str, &str)]) -> Caps {
        let map = |rows: &[(&str, &str)]| {
            rows.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        Caps {
            per_tx: "500".into(),
            per_token: Default::default(),
            per_target: map(per_target),
            per_target_daily: map(daily),
            daily_deployment: "2000".into(),
            max_position_concentration_pct: None,
            exit_capacity_pct: Caps::default_exit_capacity_pct(),
        }
    }

    #[test]
    fn a_destination_without_its_own_cap_is_refused() {
        let v = destination_limits(Some(&caps(&[], &[])), R);
        assert_eq!(v["refused"], "no_cap");
        assert_eq!(
            v["per_transfer"],
            json!({"amount":"0.00","unit":"accounting","kind":"enforced"})
        );
        assert_eq!(v["per_day"]["kind"], "general");
        assert_eq!(v["per_day"]["amount"], "2000");
    }

    #[test]
    fn a_destination_cap_is_bounded_by_per_tx_and_matched_in_any_case() {
        let lower = R.to_lowercase();
        let v = destination_limits(Some(&caps(&[(&lower, "800")], &[(&lower, "900")])), R);
        assert!(v.get("refused").is_none());
        assert_eq!(
            v["per_transfer"],
            json!({"amount":"500","unit":"accounting","kind":"enforced"})
        );
        assert_eq!(
            v["per_day"],
            json!({"amount":"900","unit":"accounting","kind":"enforced"})
        );
        let v = destination_limits(Some(&caps(&[(R, "100")], &[])), R);
        assert_eq!(v["per_transfer"]["amount"], "100");
    }

    #[test]
    fn an_unreadable_cap_is_shown_as_refused() {
        for (t, d) in [("abc", "100"), ("100", "abc")] {
            let v = destination_limits(Some(&caps(&[(R, t)], &[(R, d)])), R);
            assert_eq!(v["refused"], "unreadable_cap");
            assert_eq!(v["per_transfer"]["amount"], "0.00");
        }
    }

    #[test]
    fn without_a_mandate_nothing_limits_a_destination() {
        let v = destination_limits(None, R);
        assert_eq!(v["per_transfer"]["kind"], "none");
        assert_eq!(v["per_transfer"]["amount"], Value::Null);
    }

    #[test]
    fn gas_rows_come_only_from_a_confirmed_permission() {
        let status = json!({
            "package_status":"installed","active_verified":true,
            "operator_address": R,
            "active_permission":{"status":"permission_available","permissions":[
                {"recipient": R, "amount_base_units":"10000000000000000"}]}
        });
        let (rows, state) = gas_rows(&status, "ETH");
        assert_eq!(state, "confirmed");
        assert_eq!(rows[0]["role"], "operator");
        assert_eq!(
            rows[0]["per_transfer"],
            json!({"amount":"0.01","unit":"native","kind":"enforced"})
        );
        let mut unverified = status.clone();
        unverified["active_verified"] = json!(false);
        assert_eq!(gas_rows(&unverified, "ETH"), (Vec::new(), "unknown"));
        assert_eq!(
            gas_rows(&json!({"package_status":"not_installed"}), "ETH").1,
            "not_installed"
        );
    }
}
