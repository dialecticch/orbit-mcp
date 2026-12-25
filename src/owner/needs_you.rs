//! "Needs you": the one list of everything waiting for the owner, built on
//! the server from Orbit's own records: action reviews (approved or rejected
//! through the `/api/confirmations/{id}/approve|reject` routes), new limits
//! waiting for a signature, and a loss limit that paused new positions.
//!
//! Every title and line is in the owner's words ([`super::plain_words`]); the
//! record as Orbit keeps it travels as `technical`, which the page shows only
//! behind "details". Per-Safe setup steps and permission updates are read by
//! the page from each Safe's setup status and merged in there.

use serde::Serialize;
use serde_json::{Value, json};

use super::plain_words;
use crate::indexer::{IndexerStore, MandateProposal, PendingConfirmation};

/// How a review resolves, for the page's timing line.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ReviewTiming {
    pub id: String,
    /// `veto_window`: goes ahead at `resolve_after` unless rejected.
    /// `explicit_approval`: waits for the owner until `expires_unix`.
    pub mode: String,
    pub resolve_after: Option<i64>,
    pub expires_unix: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct NeedItem {
    pub id: String,
    /// `review` | `signature` | `notice`.
    pub kind: &'static str,
    pub title: String,
    pub detail: Option<String>,
    /// The network's key (`base`); the page shows its name as a small tag.
    pub network: Option<String>,
    pub since: i64,
    pub review: Option<ReviewTiming>,
    pub proposal_id: Option<String>,
    /// The Safe whose loss limit can be reset (`notice` items only).
    pub reset_safe: Option<String>,
    /// A change for the owner's Safe app: `{file_name, tx_builder_json, safe_app_url}`.
    pub batch: Option<Value>,
    /// Where the page's button goes: `activity`, `billing`, `wallets`, `connections`,
    /// `protection` or `layout` (the last four for `open_safe`), or
    /// `changes` (the Changes-to-approve tray, for `open_safe`).
    pub open: Option<&'static str>,
    pub open_safe: Option<String>,
    /// Orbit's own record, for "details". Never the primary text.
    pub technical: Value,
    /// Whether the owner's signature came back from a paired browser
    /// (`signature` items only). Orbit Dev fills it; absent means unknown, and
    /// the page then says nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_return: Option<SignReturn>,
    /// A time the page adds to the title, in its own time format, so items with the same title
    /// read apart: `{kind: "ordered" | "ended", at_unix}`. Absent: the title stands alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_at: Option<Value>,
}

/// Where a signature sent to a paired browser stands.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SignReturn {
    /// `sent` (waiting in the paired browser) or `received` (back in Orbit).
    pub state: SignReturnState,
    pub at_unix: i64,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SignReturnState {
    Sent,
    Received,
}

/// What the review builder needs to know about the world.
pub trait Lookup {
    /// `"300 USDC"` for a raw amount of a token, when its symbol and decimals are known.
    fn amount(&self, chain: &str, token: &str, raw: &str) -> Option<String>;
    /// The symbol of a token, when known.
    fn symbol(&self, chain: &str, token: &str) -> Option<String>;
    /// The library action's verb and token (`("deposit", "USDC")`).
    fn action(&self, machine: &str, name: &str) -> Option<(String, String)>;
    /// The protocol a library action belongs to (`"aavev3"`).
    fn protocol(&self, _machine: &str, _name: &str) -> Option<String> {
        None
    }
    /// `"300 USDC"` for a raw amount of a token named by symbol.
    fn amount_of_symbol(&self, _chain: &str, _symbol: &str, _raw: &str) -> Option<String> {
        None
    }
    /// For a move of USDC between the default Hyperliquid dex and a HIP-3 venue: the venue's
    /// `perpDexs` name and whether the move goes to it (`true`) or back from it.
    fn dex_move(&self, _machine: &str, _name: &str) -> Option<(String, bool)> {
        None
    }
    /// The line about a stop-loss given with a perp order (`call_spec_json`: the stored call).
    fn perp_stop(&self, _machine: &str, _call_spec_json: &str) -> Option<String> {
        None
    }
}

/// The parameter names the instruction templates count in the
/// action's own token (`aavev3.add_collateral.USDC` takes `amount_to_deposit`
/// in USDC). Any other amount-like key is shown raw.
const ACTION_TOKEN_AMOUNTS: &[&str] = &[
    "amount",
    "amount_to_deposit",
    "amount_to_withdraw",
    "amount_to_repay",
    "amount_to_borrow",
    "amount_to_supply",
];

/// Why an action can't be offered for a chat signature.
pub const NOT_FULLY_SHOWN: &str = "This action can't be approved from chat, because Orbit can't show all of it for you to sign. Nothing was changed. Approve it on your owner page, or adjust your limits so it no longer needs your approval.";

/// An action waiting for review, in the owner's words, decoded from the
/// STORED CALL itself (never from agent text), one labelled line per field:
/// every field of the call is shown, or `Err` and Orbit offers no signature
/// for it. Plus the signed limit it is above and by how much.
pub fn review_terms(
    c: &PendingConfirmation,
    chain: &str,
    look: &dyn Lookup,
) -> Result<Vec<String>, &'static str> {
    let call: Value = serde_json::from_str(&c.call_spec_json).map_err(|_| NOT_FULLY_SHOWN)?;
    let plain = |v: &Value| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let label = |k: &str| k.replace('_', " ");
    // An amount names its units only when the token is known; else it is
    // shown raw and said to be raw.
    let amount_on = |on: &str, token: Option<&str>, raw: &str| {
        token
            .and_then(|t| {
                look.amount(on, t, raw)
                    .or_else(|| look.amount_of_symbol(on, t, raw))
            })
            .unwrap_or_else(|| format!("{raw} (raw value)"))
    };
    let amount = |token: Option<&str>, raw: &str| amount_on(chain, token, raw);
    let fields = |prefix: &str, obj: &Value, token: Option<&str>| -> Vec<String> {
        obj.as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| {
                // Only a key known to be counted in the action's own
                // token gets its units; any other amount is shown raw.
                let value = if ACTION_TOKEN_AMOUNTS.contains(&k.as_str()) {
                    amount(token, &plain(v))
                } else if k.contains("amount") {
                    format!("{} (raw value)", plain(v))
                } else {
                    plain(v)
                };
                format!("{prefix}{}: {value}", label(k))
            })
            .collect()
    };
    // Every key of a swap order, or refuse: swapper calldata Orbit can't
    // decode, or a key it doesn't know, can't be shown.
    let swap_order = |n: usize, o: &Value| -> Result<Vec<String>, &'static str> {
        let obj = o.as_object().ok_or(NOT_FULLY_SHOWN)?;
        let input = o["input_token"].as_str();
        let output = o["output_token"].as_str();
        let mut out = Vec::new();
        for (k, v) in obj {
            let value = match k.as_str() {
                "swapper_id" => format!("route (swapper id) {}", plain(v)),
                "input_token" => format!("gives token {}", plain(v)),
                "output_token" => format!("receives token {}", plain(v)),
                "input_amount" => format!("gives {}", amount(input, &plain(v))),
                "min_output_amount" => {
                    format!("receives at least {}", amount(output, &plain(v)))
                }
                "data" if matches!(v.as_str(), Some("" | "0x")) => continue,
                _ => return Err(NOT_FULLY_SHOWN),
            };
            out.push(format!("Swap {n}: {value}"));
        }
        Ok(out)
    };
    let mut lines = Vec::new();
    match call["kind"].as_str() {
        Some(kind @ ("manage_position" | "harvest")) => {
            let name = call["mgmt_action"]
                .as_str()
                .or_else(|| call["action"].as_str())
                .ok_or(NOT_FULLY_SHOWN)?;
            // The library's own words, else the qualified name's parts
            // ("aavev3.supply.USDC").
            let (verb, token) = look.action(&c.machine, name).unwrap_or_else(|| {
                let parts: Vec<&str> = name.split('.').collect();
                match parts.as_slice() {
                    [_, verb, token] => (verb.replace('_', " "), token.to_string()),
                    _ => (name.to_string(), "?".to_string()),
                }
            });
            let protocol = look
                .protocol(&c.machine, name)
                .unwrap_or_else(|| name.split('.').next().unwrap_or("?").to_string());
            lines.push(format!("Protocol: {protocol}"));
            // A move between Hyperliquid venues is said in the owner's words, its amount in
            // 8-decimal USDC token units; nothing about it is shown raw.
            // Only when the amount is the call's one field: every field is always shown.
            if kind == "harvest"
                && call["params"].as_object().is_some_and(|p| p.len() == 1)
                && call["swap_orders"].as_array().is_none_or(|o| o.is_empty())
                && let Some((venue, to_dex)) = look.dex_move(&c.machine, name)
            {
                let amount = call["params"]["amount"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| call["params"]["amount"].as_u64().map(|v| v.to_string()))
                    .and_then(|a| a.parse::<u64>().ok())
                    .ok_or(NOT_FULLY_SHOWN)?;
                lines.push(crate::writes::in_words::dex_move_line(
                    amount, &venue, to_dex,
                ));
                lines.push(format!("Limit: {}", plain_words::review_excess(&c.reason)));
                return Ok(lines);
            }
            lines.push(format!("Action: {verb} {token} ({name})"));
            let token = Some(token.as_str()).filter(|t| *t != "?");
            if kind == "manage_position" {
                lines.extend(fields("", &call["mgmt_params"], token));
                lines.push(format!(
                    "Accounting action: {}",
                    call["acct_action"].as_str().unwrap_or("the position's own")
                ));
                lines.extend(fields("Accounting ", &call["acct_params"], token));
            } else {
                lines.extend(fields("", &call["params"], token));
                // A stop given with a perp order is part of what the owner approves.
                if let Some(line) = look.perp_stop(&c.machine, &c.call_spec_json) {
                    lines.push(line);
                }
                for (i, o) in call["swap_orders"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    lines.extend(swap_order(i + 1, o)?);
                }
            }
        }
        Some("swap") => {
            // A quote reference alone can't be shown: refuse.
            let o = call["order"].as_object().ok_or(NOT_FULLY_SHOWN)?;
            lines.extend(swap_order(1, &Value::Object(o.clone()))?);
            lines.push(format!("Received by: your wallet \"{}\"", c.machine));
        }
        Some("bridge") => {
            let o = &call["order"];
            if !o.is_object() {
                return Err(NOT_FULLY_SHOWN);
            }
            lines.push("Action: bridge".into());
            let input = o["input_token"].as_str();
            let output = o["output_token"].as_str();
            // The minimum out is counted in the output token, on the
            // destination network.
            let dest = o["dest_chain"].as_str().unwrap_or_default();
            let symbol_units = |on: &str, token: Option<&str>, units: &str| {
                token
                    .map(|t| look.symbol(on, t).unwrap_or_else(|| t.to_string()))
                    .map(|t| format!("{units} {t}"))
                    .unwrap_or_else(|| format!("{units} (token units)"))
            };
            for (k, v) in o.as_object().into_iter().flatten() {
                let value = match k.as_str() {
                    "input_amount" | "amount_raw" => amount(input, &plain(v)),
                    "min_output_amount" | "min_output_raw" => amount_on(dest, output, &plain(v)),
                    "amount" => symbol_units(chain, input, &plain(v)),
                    "min_output" => symbol_units(dest, output, &plain(v)),
                    _ if v.is_null() => "default".into(),
                    _ => plain(v),
                };
                lines.push(format!("{}: {value}", label(k)));
            }
        }
        Some("raw") => {
            // Orbit decodes no raw calldata against a reviewed ABI here, so
            // only a plain value transfer is fully shown.
            let data = call["data"].as_str().unwrap_or("?");
            if !matches!(data, "" | "0x") {
                return Err(NOT_FULLY_SHOWN);
            }
            lines.push("Action: send the network's coin".into());
            lines.push(format!(
                "To: {}",
                call["to"].as_str().ok_or(NOT_FULLY_SHOWN)?
            ));
            lines.push(format!(
                "Value: {} wei",
                call["value"].as_str().unwrap_or("0")
            ));
        }
        _ => return Err(NOT_FULLY_SHOWN),
    }
    lines.push(format!("Limit: {}", plain_words::review_excess(&c.reason)));
    Ok(lines)
}

/// A reviewed action in one line, from what is saved: the review's title with the amounts that
/// title leaves out. Reads nothing from the network; what can't be named is said to be raw.
#[cfg(feature = "write")]
pub(crate) fn review_words(c: &PendingConfirmation, chain: &str, look: &dyn Lookup) -> String {
    let title = review_item(c, chain, look).title;
    let call: Value = serde_json::from_str(&c.call_spec_json).unwrap_or_default();
    let text = |v: &Value| match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    let units = |token: Option<&str>, raw: &str| {
        token
            .and_then(|t| {
                look.amount(chain, t, raw)
                    .or_else(|| look.amount_of_symbol(chain, t, raw))
            })
            .unwrap_or_else(|| format!("{raw} (raw value, its unit isn't known)"))
    };
    let mut said = vec![title];
    match call["kind"].as_str() {
        Some("bridge") => {
            let o = &call["order"];
            let raw = text(&o["input_amount"]).or_else(|| text(&o["amount_raw"]));
            said.push(match raw {
                Some(raw) => units(o["input_token"].as_str(), &raw),
                None => "amount unknown".into(),
            });
            said.push(format!(
                "to {} on {}",
                text(&o["recipient"]).unwrap_or("a recipient that isn't saved".into()),
                text(&o["dest_chain"]).unwrap_or("an unknown network".into())
            ));
        }
        Some(kind @ ("manage_position" | "harvest")) => {
            let name = text(&call["mgmt_action"]).or_else(|| text(&call["action"]));
            let name = name.unwrap_or_default();
            let mut parts = name.split('.').skip(1);
            let (verb, token) = (parts.next().unwrap_or_default(), parts.next());
            let params = if kind == "harvest" {
                &call["params"]
            } else {
                &call["mgmt_params"]
            };
            // HyperCore counts sizes and prices of an order in 8 decimals, on every market.
            let core = |key: &str| {
                let raw = text(&params[key])?
                    .parse::<alloy::primitives::U256>()
                    .ok()?;
                Some(crate::portfolio::humanize_u256(raw, 8))
            };
            if verb == "place_limit_order" {
                said.push(core("sz").map_or("size unknown".into(), |v| format!("size {v}")));
                if let Some(price) = core("limit_px") {
                    said.push(format!("price limit {price}"));
                }
            } else {
                for (key, value) in params.as_object().into_iter().flatten() {
                    let Some(raw) = text(value).filter(|_| key.contains("amount")) else {
                        continue;
                    };
                    // As in the review: anything but the action's own amount says what it is.
                    said.push(if ACTION_TOKEN_AMOUNTS.contains(&key.as_str()) {
                        units(token, &raw)
                    } else {
                        format!("{}: {}", key.replace('_', " "), units(None, &raw))
                    });
                }
            }
        }
        _ => {}
    }
    said.join(", ")
}

/// DIA-3422: what a review adds when the agent relayed the owner's yes from chat.
pub const RELAYED_FROM_CHAT: &str =
    "Your agent says you approved this in chat. It runs only when you approve it here.";

/// DIA-3422: a review the agent relayed a yes for from chat says so; the owner confirms it here.
#[cfg_attr(not(feature = "write"), allow(unused_variables, unused_mut))]
fn relayed(mut item: NeedItem, c: &PendingConfirmation, state: &std::path::Path) -> NeedItem {
    #[cfg(feature = "write")]
    if let Some(r) = crate::pipeline::agent_approval::requested_for(state, c) {
        item.detail = Some(match item.detail.take() {
            Some(why) => format!("{why} {RELAYED_FROM_CHAT}"),
            None => RELAYED_FROM_CHAT.to_string(),
        });
        item.technical["relayed_from_chat"] = json!({
            "quote": r.user_message_quote,
            "channel": r.channel,
            "at": r.timestamp,
        });
    }
    item
}

/// A proposal's signature item with where the page's return stands: the
/// newest show of the proposal (`proposal:{id}/{presentation}`) that went
/// out with a return. No return, no field; the page then says nothing.
pub fn with_sign_return(
    mut item: NeedItem,
    proposal_id: &str,
    state: &std::path::Path,
) -> NeedItem {
    use crate::relay::returns::{Status, latest};
    item.sign_return = match latest(state, &format!("proposal:{proposal_id}/")) {
        Ok(Some((_, Status::Sent { at }))) => Some(SignReturn {
            state: SignReturnState::Sent,
            at_unix: i64::try_from(at).unwrap_or(i64::MAX),
        }),
        Ok(Some((_, Status::Received { at }))) => Some(SignReturn {
            state: SignReturnState::Received,
            at_unix: i64::try_from(at).unwrap_or(i64::MAX),
        }),
        _ => None,
    };
    item
}

/// One review in the owner's words.
pub fn review_item(c: &PendingConfirmation, chain: &str, look: &dyn Lookup) -> NeedItem {
    let summary: Value = serde_json::from_str(&c.summary_json).unwrap_or_default();
    let title = match summary["kind"].as_str() {
        Some("swap") => {
            let o = &summary["order"];
            let input = o["input_token"]
                .as_str()
                .zip(o["input_amount"].as_str())
                .and_then(|(t, a)| look.amount(chain, t, a));
            let output = o["output_token"]
                .as_str()
                .and_then(|t| look.symbol(chain, t));
            plain_words::swap_title(input, output)
        }
        Some(kind @ ("manage_position" | "harvest")) => {
            let name = summary["mgmt_action"]
                .as_str()
                .or_else(|| summary["action"].as_str());
            let (verb, token) = name
                .and_then(|n| look.action(&c.machine, n))
                .map(|(v, t)| (Some(v), Some(t)))
                .unwrap_or((name.map(str::to_string), None));
            let call: Value = serde_json::from_str(&c.call_spec_json).unwrap_or_default();
            verb.as_deref()
                .and_then(|v| {
                    plain_words::perp_order_title(
                        v,
                        &call["params"],
                        token.as_deref().unwrap_or_default(),
                    )
                })
                .unwrap_or_else(|| {
                    plain_words::action_title(Some(kind), verb.as_deref(), token.as_deref())
                })
        }
        other => plain_words::action_title(other, None, None),
    };
    // The library action's protocol, so the Activity entry can tell a perp from a position.
    let protocol = summary["mgmt_action"]
        .as_str()
        .or_else(|| summary["action"].as_str())
        .and_then(|n| look.protocol(&c.machine, n));
    NeedItem {
        title_at: None,
        sign_return: None,
        id: format!("review:{}", c.id),
        kind: "review",
        title,
        detail: Some(plain_words::review_why(&c.reason)),
        network: Some(chain.to_string()).filter(|c| !c.is_empty()),
        since: c.created_unix,
        review: Some(ReviewTiming {
            id: c.id.clone(),
            mode: c.mode.clone(),
            resolve_after: c.resolve_after,
            expires_unix: c.expires_unix,
        }),
        proposal_id: None,
        reset_safe: None,
        batch: None,
        open: None,
        open_safe: None,
        technical: json!({
            "review": c.id,
            "safe": c.machine,
            "reason": c.reason,
            "action": summary,
            "protocol": protocol,
            "requested_by": c.initiator,
        }),
    }
}

/// New limits waiting for the owner's signature.
pub fn proposal_item(p: &MandateProposal) -> NeedItem {
    NeedItem {
        title_at: None,
        sign_return: None,
        id: format!("proposal:{}", p.id),
        kind: "signature",
        title: "Approve your agent’s new limits".into(),
        detail: Some("Waiting for your signature. Nothing changes until you sign.".into()),
        network: None,
        since: p.created_unix,
        review: None,
        proposal_id: Some(p.id.clone()),
        reset_safe: None,
        batch: None,
        open: None,
        open_safe: None,
        technical: json!({"proposal": p.id, "safe": p.machine}),
    }
}

/// A loss limit that paused new positions on one Safe.
pub fn breaker_item(
    machine: &str,
    chain: &str,
    tripped_unix: i64,
    escalated: bool,
    reason: &str,
) -> NeedItem {
    NeedItem {
        title_at: None,
        sign_return: None,
        id: format!("breaker:{machine}"),
        kind: "notice",
        title: "Your loss limit paused new positions".into(),
        detail: Some(if escalated {
            "Closing positions still works. It won’t restart by itself this time: look at what happened, then restart it.".into()
        } else {
            "Closing positions still works. It restarts by itself when the losses age out, or you can restart it now.".into()
        }),
        network: Some(chain.to_string()).filter(|c| !c.is_empty()),
        since: tripped_unix,
        review: None,
        proposal_id: None,
        reset_safe: Some(machine.to_string()),
        batch: None,
        open: None,
        open_safe: None,
        technical: json!({"safe": machine, "reason": reason, "escalated": escalated}),
    }
}

/// Order: reviews first (they can go ahead on their own), soonest first;
/// then signatures; then notices.
pub fn order(items: &mut [NeedItem]) {
    let rank = |k: &str| match k {
        "review" => 0,
        "signature" => 1,
        _ => 2,
    };
    items.sort_by_key(|i| {
        let due = i
            .review
            .as_ref()
            .map(|r| r.resolve_after.unwrap_or(r.expires_unix))
            .unwrap_or(i.since);
        (rank(i.kind), due, i.id.clone())
    });
}

/// The list from the store. `chains` maps a Safe's name to its network key.
pub fn collect(
    store: &std::sync::Mutex<IndexerStore>,
    state: &std::path::Path,
    chains: &std::collections::BTreeMap<String, String>,
    look: &dyn Lookup,
    now: i64,
) -> crate::error::Result<Vec<NeedItem>> {
    let (reviews, proposals) = {
        let guard = store
            .lock()
            .map_err(|_| crate::error::Error::Internal(eyre::eyre!("state store busy")))?;
        (guard.list_pending(None, now)?, guard.list_proposals(now)?)
    };
    let chain = |m: &str| chains.get(m).cloned().unwrap_or_default();
    let mut items: Vec<NeedItem> = reviews
        .iter()
        // A practice run never waits for the owner.
        .filter(|c| c.target != "dev")
        .map(|c| relayed(review_item(c, &chain(&c.machine), look), c, state))
        .collect();
    items.extend(
        proposals
            .iter()
            .map(|p| with_sign_return(proposal_item(p), &p.id, state)),
    );
    for machine in chains.keys() {
        let trip = store
            .lock()
            .ok()
            .and_then(|g| g.latest_breaker_trip(machine).ok().flatten());
        if let Some(t) = trip
            && t.cleared_unix.is_none()
        {
            items.push(breaker_item(
                machine,
                &chain(machine),
                t.tripped_unix,
                t.escalated,
                &t.reason,
            ));
        }
    }
    items.extend(
        super::onchain_pause::waiting(state)
            .iter()
            .map(super::onchain_pause::need_item),
    );
    items.extend(
        super::stop_for_good_route::waiting(state)
            .iter()
            .map(super::stop_for_good_route::need_item),
    );
    items.extend(hyperliquid_items(state, chains));
    order(&mut items);
    Ok(items)
}

/// DIA-3417: orders on a Safe's Hyperliquid account that Orbit didn't send. The alert (Orbit stopped
/// using its key) and the notice ("I also trade this account myself") both open the Safe's
/// Hyperliquid settings, where the owner answers.
pub fn hyperliquid_items(
    state: &std::path::Path,
    chains: &std::collections::BTreeMap<String, String>,
) -> Vec<NeedItem> {
    use crate::hl_monitor::words;
    let mut out = Vec::new();
    for (safe, w) in crate::hl_monitor::open_alerts(state) {
        if !chains.contains_key(&w.machine) {
            continue;
        }
        let since = i64::try_from(w.last_checked_ms / 1000).unwrap_or_default();
        let technical =
            |rows: &[crate::hl_monitor::Foreign]| json!({"safe": safe, "orders_and_fills": rows});
        if !w.foreign.is_empty() {
            out.push(NeedItem {
                title_at: None,
                sign_return: None,
                id: format!("{HL_ORDERS_PREFIX}{safe:#x}"),
                kind: "notice",
                title: words::ALERT_TITLE.into(),
                detail: Some(
                    words::alert_detail(&crate::hl_agent::LocalStop::for_safe(state, safe)).into(),
                ),
                network: chains.get(&w.machine).cloned(),
                since,
                review: None,
                proposal_id: None,
                reset_safe: None,
                batch: None,
                open: Some("hyperliquid"),
                open_safe: Some(w.machine.clone()),
                technical: technical(&w.foreign),
            });
        }
        // #374: while the earlier orders' alert stands, it is the wallet's only item. Orbit's key
        // stays stopped until the owner answers it, so "Orbit kept using its key" waits until then.
        if crate::hl_monitor::notice_shows(&w) {
            out.push(NeedItem {
                title_at: None,
                sign_return: None,
                id: format!("{HL_NOTICE_PREFIX}{safe:#x}"),
                kind: "notice",
                title: words::ALERT_TITLE.into(),
                detail: Some(words::NOTICE_DETAIL.into()),
                network: chains.get(&w.machine).cloned(),
                since,
                review: None,
                proposal_id: None,
                reset_safe: None,
                batch: None,
                open: Some("hyperliquid"),
                open_safe: Some(w.machine.clone()),
                technical: technical(&w.noticed),
            });
        }
    }
    out
}

/// DIA-3417: the ids of the Hyperliquid alert and notice.
pub const HL_ORDERS_PREFIX: &str = "hyperliquid-orders:";
pub const HL_NOTICE_PREFIX: &str = "hyperliquid-notice:";

/// The production lookup: token metadata from the indexer, actions from each
/// Safe's instruction library.
pub struct CtxLookup<'a>(pub &'a crate::pipeline::PipelineCtx);
impl Lookup for CtxLookup<'_> {
    fn perp_stop(&self, machine: &str, call_spec_json: &str) -> Option<String> {
        let safe = self.0.settings.machines.get(machine)?.safe;
        let state = self.0.settings.state_dir();
        let p = crate::tools::perp_stops::stop_for_call(&state, safe, call_spec_json)?;
        crate::tools::perp_stops::review_stop_line(&p)
    }
    fn amount(&self, chain: &str, token: &str, raw: &str) -> Option<String> {
        let (symbol, decimals) = self
            .0
            .indexer
            .lock()
            .ok()?
            .get_token_meta(chain, token)
            .ok()??;
        let (symbol, decimals) = (symbol?, decimals?);
        let v = raw.parse::<alloy::primitives::U256>().ok()?;
        Some(format!(
            "{} {symbol}",
            crate::portfolio::humanize_u256(v, decimals)
        ))
    }
    fn symbol(&self, chain: &str, token: &str) -> Option<String> {
        self.0
            .indexer
            .lock()
            .ok()?
            .get_token_meta(chain, token)
            .ok()??
            .0
    }
    fn action(&self, machine: &str, name: &str) -> Option<(String, String)> {
        let a = self.0.libraries.get(machine)?.get(name).ok()?;
        Some((a.action.to_string(), a.token.to_string()))
    }
    fn protocol(&self, machine: &str, name: &str) -> Option<String> {
        let a = self.0.libraries.get(machine)?.get(name).ok()?;
        Some(a.protocol.to_string())
    }
    fn dex_move(&self, machine: &str, name: &str) -> Option<(String, bool)> {
        let lib = self.0.libraries.get(machine)?;
        let a = lib.get(name).ok()?;
        let to_dex = match a.action.as_str() {
            crate::packages::MOVE_TO_DEX_VERB => true,
            crate::packages::MOVE_FROM_DEX_VERB => false,
            _ => return None,
        };
        if a.protocol != "hyperliquid" {
            return None;
        }
        // The dex the composed position pins, named by the saved (verified) market list.
        let state = self.0.settings.state_dir();
        let root = format!("{:?}", lib.root());
        let position = a.instruction.position_id.to_string();
        let dex: u32 = crate::compose::load_caliber_for_root(&state, machine, &root)?
            .doc
            .positions
            .iter()
            .find(|p| p.position_id == position)?
            .vars
            .get("dex")?
            .parse()
            .ok()?;
        let safe = self.0.cfg(machine).ok()?.safe;
        let venue = crate::perp_markets::load(&state, safe)
            .ok()??
            .markets
            .into_iter()
            .find(|m| m.dex_index == dex)?
            .market
            .dex;
        Some((crate::writes::in_words::safe_venue(&venue)?, to_dex))
    }
    fn amount_of_symbol(&self, chain: &str, symbol: &str, raw: &str) -> Option<String> {
        let chain_id = crate::chain::chain_id_for(chain)?;
        let (address, _) = crate::erc20_allowlist::known_tokens(chain_id)
            .into_iter()
            .find(|(_, s)| s.eq_ignore_ascii_case(symbol))?;
        self.amount(chain, &format!("{address:?}"), raw)
    }
}

#[cfg(test)]
#[path = "needs_you_tests.rs"]
mod tests;

#[cfg(all(test, feature = "write"))]
mod earlier_alert_alone_tests {
    use crate::hl_monitor::{Foreign, Watch};

    fn order(oid: u64) -> Foreign {
        Foreign {
            kind: "open_order".into(),
            coin: "BTC".into(),
            oid: Some(oid),
            tid: None,
            side: Some("B".into()),
            size: Some("0.01".into()),
            price: Some("60000".into()),
            time_ms: 1_000,
        }
    }

    /// #374: an alert for orders seen before "I also trade this account myself" and a notice for
    /// orders seen after it. While the alert stands, only it shows; once it is answered, the
    /// notice shows. Same words as before, only the order changes.
    #[test]
    fn the_earlier_orders_alert_shows_alone_and_the_notice_follows_it() {
        let dir = tempfile::tempdir().unwrap();
        let safe = alloy::primitives::Address::repeat_byte(7);
        let chains =
            std::collections::BTreeMap::from([("hl-safe".to_string(), "HyperEVM".to_string())]);
        let mut w = Watch {
            machine: "hl-safe".into(),
            foreign: vec![order(1)],
            noticed: vec![order(2)],
            ..Default::default()
        };
        crate::hl_monitor::save_watch_for_tests(dir.path(), safe, &w);
        let items = super::hyperliquid_items(dir.path(), &chains);
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(
            ids,
            [format!("{}{safe:#x}", super::HL_ORDERS_PREFIX)],
            "{ids:?}"
        );
        // The Hyperliquid panel asks the same rule.
        assert!(!crate::hl_monitor::notice_shows(&w));
        assert_eq!(
            items[0].detail.as_deref(),
            Some(crate::hl_monitor::words::alert_detail(
                &crate::hl_agent::LocalStop::for_safe(dir.path(), safe)
            ))
        );

        // The owner answered the alert ("I placed these"): the notice now shows, in its words.
        w.foreign.clear();
        crate::hl_monitor::save_watch_for_tests(dir.path(), safe, &w);
        let items = super::hyperliquid_items(dir.path(), &chains);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, format!("{}{safe:#x}", super::HL_NOTICE_PREFIX));
        assert_eq!(
            items[0].detail.as_deref(),
            Some(crate::hl_monitor::words::NOTICE_DETAIL)
        );
        assert!(crate::hl_monitor::notice_shows(&w));
        // The panel's source uses the rule, not its own condition.
        let panel = include_str!("../tools/hl_owner_steps.rs");
        assert!(panel.contains("\"notice\": crate::hl_monitor::notice_shows(&w)"));
    }
}
