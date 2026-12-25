//! What a waiting send does, in words a person can decide on: the question before it is cancelled
//! (`cancel::question`).
//!
//! A simulation already restates its action from evidence (`in_words`): the market by name, the
//! side, amounts with their unit. That sentence is kept by the simulation's receipt and saved with
//! the send, next to the recipient the call fixes. Without it, only the fields named here are
//! shown, and what they can't say is said to be unknown. Never a guess, never an unnamed field.
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

use alloy::primitives::Address;
use serde_json::Value;

/// How long a simulation's sentence is kept for its send. In memory only.
const KEPT_S: i64 = 600;
/// In a `broadcast_probe`: the sentence, the recipient, and whether it reduces or protects.
pub(crate) const WORDS: &str = "words";
pub(crate) const RECIPIENT: &str = "recipient";
pub(crate) const REDUCES: &str = "reduces";

fn kept() -> &'static Mutex<HashMap<String, (i64, String)>> {
    static KEPT: OnceLock<Mutex<HashMap<String, (i64, String)>>> = OnceLock::new();
    KEPT.get_or_init(Default::default)
}

/// Keeps what a successful simulation said it does, without its verdict line.
pub(crate) fn keep(receipt: &str, said: &super::in_words::Restatement, now: i64) {
    let Some(does) = said
        .in_words
        .strip_prefix(&said.verdict)
        .and_then(|rest| rest.trim_start().lines().next())
        .filter(|line| !line.is_empty())
    else {
        return;
    };
    keep_line(receipt, does, now);
}

/// The same for an action sent after a review: the review's own words (`needs_you::review_words`).
pub(crate) fn keep_line(receipt: &str, does: &str, now: i64) {
    let mut kept = kept().lock().unwrap_or_else(|e| e.into_inner());
    kept.retain(|_, (at, _)| now - *at <= KEPT_S);
    kept.insert(receipt.into(), (now, does.into()));
}

/// The same call got a new receipt: its sentence goes with it.
pub(crate) fn carry(from: &str, to: &str) {
    let mut kept = kept().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(words) = kept.get(from).cloned() {
        kept.insert(to.into(), words);
    }
}

pub(crate) fn of(receipt: &str) -> Option<String> {
    let kept = kept().lock().unwrap_or_else(|e| e.into_inner());
    kept.get(receipt).map(|(_, words)| words.clone())
}

/// Whom the instruction pays, where it fixes that itself.
pub(crate) fn recipient(action: &crate::instructions::Action) -> Option<Address> {
    use crate::instructions::operational::{decode_erc20, decode_fixed};
    decode_erc20(action)
        .map(|t| t.recipient)
        .or_else(|_| decode_fixed(action).map(|t| t.recipient))
        .ok()
}

/// Whether the action closes, repays, adds collateral or cancels an order: ending it leaves a
/// position or loan as it is. `classification` is the policy's.
pub(crate) fn reduces(classification: Option<&str>, summary_json: &str) -> bool {
    super::take_number::is_way_out(classification, summary_json)
        || crate::onboard::corridor::action_from_summary(summary_json)
            .is_some_and(|action| PROTECTS.contains(&action.split('.').nth(1).unwrap_or(&action)))
}

/// The packages' verbs that keep a loan or position safe without being an exit by their signed
/// direction, as the packages' registry names them. A new one there belongs here too
/// (`every_published_verb_is_decided`).
const PROTECTS: &[&str] = &[
    "add_collateral",
    "repay_asset",
    "cancel_order",
    "cancel_order_by_oid",
    "deposit_usdc_for_perp",
    "transfer_usdc_spot_to_perp",
    "move_usdc_to_dex",
];

fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
    .filter(|s| s.len() <= 80 && !s.chars().any(char::is_control))
}

/// The saved call. An older row carries it as a JSON string.
fn call(detail: &Value) -> Value {
    match &detail["call"] {
        Value::String(raw) => serde_json::from_str(raw).unwrap_or_default(),
        other => other.clone(),
    }
}

/// `amount` of `token`, which only the row's smallest units are known of.
fn amount(value: &Value, token: Option<String>) -> String {
    let of = token.map_or("a token Orbit can't name here".into(), |t| {
        format!("token {t}")
    });
    match text(value) {
        Some(raw) => format!("{raw} of the smallest units of {of}"),
        None => format!("an amount Orbit didn't save, in {of}"),
    }
}

/// What the row's send does. The saved sentence, or the named fields of its kind of action.
pub(crate) fn describe(detail: &Value) -> String {
    let probe = &detail["broadcast_probe"];
    let paid = text(&probe[RECIPIENT]);
    if let Some(words) = probe[WORDS].as_str().filter(|w| !w.is_empty()) {
        let mut words = words.trim_end_matches('.').to_owned();
        // What a swap brings was only expected when it was simulated.
        if call(detail)["kind"] == "swap" && !words.contains("about") {
            words.push_str(" (amounts as simulated)");
        }
        return match paid {
            Some(to) => format!("{words}, to {to}"),
            None => words,
        };
    }
    let call = call(detail);
    match call["kind"].as_str() {
        Some("bridge") => {
            let order = &call["order"];
            format!(
                "Move {} to {}, to {}",
                amount(&order["input_amount"], text(&order["input_token"])),
                text(&order["dest_chain"]).unwrap_or("a network Orbit didn't save".into()),
                text(&order["recipient"]).unwrap_or("a recipient Orbit didn't save".into()),
            )
        }
        Some("swap") => {
            let order = &call["order"];
            format!(
                "Swap {} for {}",
                amount(&order["input_amount"], text(&order["input_token"])),
                text(&order["output_token"])
                    .map_or("a token Orbit didn't save".into(), |t| format!("token {t}")),
            )
        }
        Some("manage_position" | "harvest") => {
            let name = call.get("mgmt_action").or(call.get("action"));
            let name = name
                .and_then(text)
                .unwrap_or("an action without a name".into());
            let params = if call["mgmt_params"].is_object() {
                &call["mgmt_params"]
            } else {
                &call["params"]
            };
            let mut said = vec![format!("Run {}", name.replace(['.', '_'], " "))];
            if let Some(market) = text(&params["asset"]).or_else(|| text(&params["market"])) {
                said.push(format!("market number {market}, name unknown"));
            }
            if let Some(side) = params["is_buy"].as_bool() {
                said.push(if side { "a buy" } else { "a sell" }.into());
            }
            if let Some(raw) = text(&params["amount"]) {
                said.push(format!("amount {raw} in the token's smallest units"));
            } else {
                said.push("amount unknown".into());
            }
            if let Some(to) = paid {
                said.push(format!("to {to}"));
            }
            said.join(", ")
        }
        _ => "An action whose market, recipient and amount Orbit didn't save".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TO: &str = "0x00000000000000000000000000000000000000aa";

    #[test]
    fn the_simulations_sentence_is_used_with_the_full_recipient() {
        let said = super::super::in_words::Restatement {
            verdict: "Ready.".into(),
            in_words: "Ready.\nSwap 20 USDC for 0.01 WETH.\nA note.".into(),
        };
        keep("sim_a", &said, 1_000);
        carry("sim_a", "sim_b");
        let words = of("sim_b").unwrap();
        assert_eq!(words, "Swap 20 USDC for 0.01 WETH.");
        let detail = json!({"broadcast_probe": {WORDS: words, RECIPIENT: TO}});
        assert_eq!(
            describe(&detail),
            format!("Swap 20 USDC for 0.01 WETH, to {TO}")
        );
        assert!(of("sim_unknown").is_none());
        let mut swap = detail;
        swap["call"] = json!({"kind": "swap"});
        assert!(describe(&swap).contains("WETH (amounts as simulated), to "));
    }

    /// A send that gets a new receipt, once or again, keeps its sentence and its key.
    #[test]
    fn a_new_receipt_keeps_the_sentence() {
        keep_line("sim_first", "Swap 1 USDC.", 1_000);
        let first = super::super::execute::ExecuteArgsCore {
            sim_receipt: "sim_first".into(),
            idempotency_key: "key".into(),
            initiator: "agent".into(),
            target: super::super::ExecTarget::Mainnet,
        };
        let third = first.with_receipt("sim_second").with_receipt("sim_third");
        assert_eq!(third.sim_receipt, "sim_third");
        assert_eq!(third.idempotency_key, "key");
        assert_eq!(of("sim_third").unwrap(), "Swap 1 USDC.");
    }

    /// Each kind without a saved sentence: its named fields, what is unknown said so, and nothing
    /// that was added to the call later.
    #[test]
    fn each_kind_names_its_fields_and_what_is_unknown() {
        let secret = "do not show";
        for (call, shown) in [
            (
                json!({"kind": "manage_position", "mgmt_action": "perps.open", "later": secret,
                    "mgmt_params": {"asset": "3", "is_buy": true, "amount": "250", "later": secret}}),
                vec![
                    "perps open",
                    "market number 3, name unknown",
                    "a buy",
                    "amount 250 in",
                ],
            ),
            (
                json!({"kind": "manage_position", "mgmt_action": "lend.withdraw.USDC",
                    "mgmt_params": {"x": secret}}),
                vec!["lend withdraw USDC", "amount unknown"],
            ),
            (
                json!({"kind": "harvest", "action": "erc20.transfer_to_address.USDC",
                    "params": {"amount": "5"}}),
                vec!["transfer to address", "amount 5 in", TO],
            ),
            (
                json!({"kind": "swap", "later": secret, "order": {"input_token": "0x01",
                    "output_token": "0x02", "input_amount": "7", "data": secret}}),
                vec!["Swap 7 of the smallest units of token 0x01 for token 0x02"],
            ),
            (
                json!({"kind": "bridge", "order": {"input_token": "0x01", "input_amount": "7",
                    "dest_chain": "mainnet", "recipient": TO, "later": secret}}),
                vec!["Move 7", "to mainnet", TO],
            ),
            (json!({"kind": "raw", "data": secret}), vec!["didn't save"]),
        ] {
            let probe = json!({RECIPIENT: TO});
            for call in [call.clone(), json!(call.to_string())] {
                let said = describe(&json!({"broadcast_probe": probe, "call": call}));
                for part in &shown {
                    assert!(said.contains(part), "{part}: {said}");
                }
                assert!(!said.contains(secret), "{said}");
            }
        }
    }

    #[test]
    fn only_an_action_that_reduces_or_protects_is_marked() {
        let of =
            |action: &str| json!({"kind": "manage_position", "mgmt_action": action}).to_string();
        assert!(reduces(Some("exit"), "{}"));
        assert!(reduces(Some("increase"), &of("lend.repay_asset.USDC")));
        assert!(reduces(Some("increase"), &of("lend.add_collateral.USDC")));
        assert!(reduces(Some("neutral"), &of("perps.cancel_order")));
        assert!(!reduces(Some("increase"), &of("perps.open")));
    }

    /// Every verb of the packages' registry (`instruction-directions.yaml`, 19 Dec 2026) with its
    /// signed direction. An exit is marked by that; of the others, only those that protect.
    #[test]
    fn every_published_verb_is_decided() {
        let increases = "borrow borrow_asset buy_spot deposit deposit_vault lend_to_market \
            place_limit_order transfer_to_address unwrap_and_transfer_native \
            unwrap_and_transfer_native_fixed unwrap_and_transfer_native_fixed_cooldown";
        let neutral = "account account_approval account_collateral account_debt account_in_coin0 \
            account_loan account_vault add_api_wallet approve_spender cancel_approval harvest \
            harvest_from_minter move_usdc_from_dex request_redeem request_redeem_relative";
        let exits = "claim_assets close_position emergency_redeem_vault emergency_redeem_vault_v2 \
            redeem_from_market_relative redeem_vault redeem_vault_relative repay_asset sell_spot \
            transfer_usdc_perp_to_spot withdraw_balanced withdraw_balanced_relative \
            withdraw_collateral withdraw_from_market withdraw_usdc_to_evm withdraw_vault";
        let marked = |class: &str, verb: &str| {
            let call = json!({"kind": "manage_position", "mgmt_action": format!("p.{verb}.T")});
            reduces(Some(class), &call.to_string())
        };
        for verb in increases.split_whitespace() {
            assert!(!marked("increase", verb), "{verb}");
        }
        for verb in neutral.split_whitespace() {
            assert!(!marked("neutral", verb), "{verb}");
        }
        for verb in exits.split_whitespace() {
            assert!(marked("exit", verb), "{verb}");
        }
        for verb in PROTECTS {
            assert!(
                marked("increase", verb) && marked("neutral", verb),
                "{verb}"
            );
        }
    }
}
