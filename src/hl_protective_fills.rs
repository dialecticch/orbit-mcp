//! What happened to the stop-loss and take-profit orders Orbit placed (issue 280).
//!
//! The Hyperliquid order check (`hl_monitor::check`) already reads the account's fills and open
//! orders every minute. Fills whose order id is one of Orbit's protective ids are its own and were
//! skipped there without a word. Here they are recorded where the agent and the owner read: one
//! operation row per order (`hl-protective-fill-<oid>`), which `list_operations` and the activity
//! feed show, and the placing row says what became of its order. No alert, nothing on the
//! owner's Needs-you list: a stop doing its job is information.
//!
//! Read-only towards the exchange. Nothing here changes what the order check judges: it runs after
//! the judgement is saved, on a copy of the protective ids taken before any claim is added, and a
//! failure here is logged and dropped.
//!
//! A placed order that is neither open nor in the fills read gets one `orderStatus` read (at most
//! [`STATUS_READS_PER_CHECK`] a check, each order again only after [`STATUS_RECHECK_MS`]) to tell a
//! cancelled order from one that filled before the fills window.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use serde_json::{Value, json};

use crate::indexer::store::{IndexerStore, OperationRow};
use crate::reliability::status;

const KIND: &str = "hyperliquid_protective_order";
const FILL_PREFIX: &str = "hl-protective-fill-";
/// The placing rows: `protect_position`'s legs and a perp order's attached stop.
const PLACING_PREFIXES: [&str; 2] = ["hl-protect-", "hl-perp-stop-"];
pub const STATUS_READS_PER_CHECK: usize = 3;
pub const STATUS_RECHECK_MS: u64 = 60 * 60 * 1000;
/// A just-placed order may not be listed yet: not asked about before this age.
const SETTLE_MS: u64 = 2 * 60 * 1000;

/// One order Orbit placed, from its placing row.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub op_id: String,
    pub oid: u64,
    /// `sl` or `tp`.
    pub kind: String,
    pub market: String,
    pub placed_ms: u64,
    /// `filled` | `partly_filled` | `no_longer_open`, once known.
    pub outcome: Option<String>,
    pub status_checked_ms: Option<u64>,
    /// The order Orbit placed in its place (a perp-order stop resized or replaced).
    pub replaced_by: Option<u64>,
    /// The token the market settles profit and loss in, read when the order was placed. `None`
    /// for a row from before 0.1.19 or a failed read: the sentence then names no token.
    pub quote: Option<String>,
}

/// The placing rows of `machine` whose order id is one of Orbit's protective ids.
pub fn placed(store: &IndexerStore, machine: &str, protective: &BTreeSet<u64>) -> Vec<Placed> {
    let Ok(rows) = store.operations_of_kind(KIND) else {
        return Vec::new();
    };
    rows.into_iter()
        .filter(|r| r.machine == machine && r.status == status::EXECUTED)
        .filter(|r| PLACING_PREFIXES.iter().any(|p| r.id.starts_with(p)))
        .filter_map(|r| {
            let d: Value = serde_json::from_str(&r.detail_json).ok()?;
            let oid = d["detail"]["oid"].as_u64()?;
            protective.contains(&oid).then(|| Placed {
                op_id: r.id.clone(),
                oid,
                kind: d["detail"]["kind"].as_str().unwrap_or("sl").to_string(),
                market: d["detail"]["market"].as_str().unwrap_or("?").to_string(),
                placed_ms: u64::try_from(r.created_unix).unwrap_or(0) * 1000,
                outcome: d["trigger_outcome"]["state"].as_str().map(str::to_string),
                status_checked_ms: d["trigger_outcome"]["status_checked_ms"].as_u64(),
                replaced_by: d["replaced_by"].as_u64(),
                quote: d["detail"]["quote"]
                    .as_str()
                    .filter(|q| safe_token(q))
                    .map(str::to_string),
            })
        })
        .collect()
}

/// `sl` or `tp` for each of Orbit's protective orders that has a placing row.
pub fn kinds(
    store: &Mutex<IndexerStore>,
    machine: &str,
    protective: &BTreeSet<u64>,
) -> BTreeMap<u64, String> {
    let guard = store.lock().unwrap_or_else(|p| p.into_inner());
    placed(&guard, machine, protective)
        .into_iter()
        .map(|p| (p.oid, p.kind))
        .collect()
}

/// A signed decimal as an integer at 10^-SCALE.
const SCALE: u32 = 10;

pub(crate) fn fixed(text: &str) -> Option<i128> {
    let (neg, digits) = match text.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, text),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty()
        || fraction.len() > SCALE as usize
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let m: i128 = format!("{whole}{fraction:0<width$}", width = SCALE as usize)
        .parse()
        .ok()?;
    Some(if neg { -m } else { m })
}

fn text(v: i128) -> String {
    let neg = v < 0;
    let digits = format!("{:0>width$}", v.unsigned_abs(), width = SCALE as usize + 1);
    let (whole, fraction) = digits.split_at(digits.len() - SCALE as usize);
    let fraction = fraction.trim_end_matches('0');
    let body = if fraction.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{fraction}")
    };
    if neg { format!("-{body}") } else { body }
}

/// The fills of one order, merged by trade id with those already recorded.
fn merged(previous: Option<&Value>, new: &[&Value]) -> Vec<Value> {
    let mut by_tid: BTreeMap<u64, Value> = BTreeMap::new();
    for f in previous
        .and_then(|d| d["fills"].as_array())
        .into_iter()
        .flatten()
        .chain(new.iter().copied())
    {
        // Only values Orbit parsed are kept (agent-readable): exact decimals, a short plain token name.
        let parsed = |k: &str| f[k].as_str().and_then(fixed).map(text);
        let (Some(tid), Some(px), Some(sz)) = (f["tid"].as_u64(), parsed("px"), parsed("sz"))
        else {
            continue;
        };
        let token = f["feeToken"].as_str().filter(|t| {
            !t.is_empty() && t.len() <= 12 && t.bytes().all(|b| b.is_ascii_alphanumeric())
        });
        by_tid.entry(tid).or_insert_with(|| {
            json!({"tid": tid, "px": px, "sz": sz, "closedPnl": parsed("closedPnl"),
                   "fee": parsed("fee"), "feeToken": token, "time": f["time"].as_u64()})
        });
    }
    by_tid.into_values().collect()
}

/// Size, size-weighted price, realised profit or loss, fees and the last fill's time.
#[derive(Debug, Clone, PartialEq)]
pub struct Totals {
    pub size: String,
    pub price: String,
    pub realised: String,
    pub fees: String,
    /// The token Hyperliquid named for the fees, when every fill names the same plain one.
    pub fee_token: Option<String>,
    pub last_ms: u64,
}

pub fn totals(fills: &[Value]) -> Option<Totals> {
    let (mut sz, mut notional, mut pnl, mut fee, mut last) = (0i128, 0i128, 0i128, 0i128, 0u64);
    let tokens: BTreeSet<Option<&str>> = fills.iter().map(|f| f["feeToken"].as_str()).collect();
    let fee_token = match tokens.into_iter().collect::<Vec<_>>().as_slice() {
        [Some(t)] => Some((*t).to_string()),
        _ => None,
    };
    for f in fills {
        let s = fixed(f["sz"].as_str()?)?;
        let p = fixed(f["px"].as_str()?)?;
        sz = sz.checked_add(s)?;
        notional = notional.checked_add(s.checked_mul(p)? / 10i128.pow(SCALE))?;
        pnl = pnl.checked_add(f["closedPnl"].as_str().and_then(fixed).unwrap_or(0))?;
        fee = fee.checked_add(f["fee"].as_str().and_then(fixed).unwrap_or(0))?;
        last = last.max(f["time"].as_u64().unwrap_or(0));
    }
    if sz == 0 {
        return None;
    }
    // Two decimals more than the fills show is plenty for a price people read.
    let avg = notional.checked_mul(10i128.pow(SCALE))? / sz;
    let avg = avg / 10i128.pow(SCALE - 6) * 10i128.pow(SCALE - 6);
    Some(Totals {
        size: text(sz),
        price: text(avg),
        realised: text(pnl),
        fees: text(fee),
        fee_token,
        last_ms: last,
    })
}

fn order_words(kind: &str) -> &'static str {
    if kind == "tp" {
        "take-profit"
    } else {
        "stop-loss"
    }
}

fn coin_of(market: &str) -> &str {
    market.strip_suffix("-PERP").unwrap_or(market)
}

/// A profit or loss as people read it: always signed, "+" for a gain.
fn signed(pnl: &str) -> String {
    if pnl.starts_with('-') || fixed(pnl) == Some(0) {
        pnl.to_string()
    } else {
        format!("+{pnl}")
    }
}

/// A token name as Hyperliquid's lists give it, safe to put in a sentence.
fn safe_token(q: &str) -> bool {
    !q.is_empty() && q.len() <= 16 && q.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The sentence for a filled or partly filled order. Agent- and owner-read. `quote`: the token the
/// market settles profit and loss in, as read when the order was placed; without it the amount
/// stands alone, never with a guessed token.
pub fn fill_sentence(
    kind: &str,
    market: &str,
    t: &Totals,
    partly: bool,
    quote: Option<&str>,
) -> String {
    let what = order_words(kind);
    let coin = coin_of(market);
    let pnl = match quote {
        Some(q) => format!("{} {q}", signed(&t.realised)),
        None => signed(&t.realised),
    };
    // The fee clause names the token Hyperliquid reported, and is left out when it named none (or several).
    let fees = t
        .fee_token
        .as_deref()
        .map(|token| format!(", before {} {token} in fees", t.fees))
        .unwrap_or_default();
    if partly {
        format!(
            "Your {what} on {coin} was triggered and partly filled: {} at an average price of {}. Profit or loss so far: {pnl}{fees}. The rest of the order stays open.",
            t.size, t.price
        )
    } else {
        format!(
            "Your {what} on {coin} was triggered and filled: {} at an average price of {}. Profit or loss on this close: {pnl}{fees}.",
            t.size, t.price
        )
    }
}

/// Filled, but the fills fell before what Orbit read. Agent- and owner-read.
pub fn filled_unread_sentence(kind: &str, market: &str) -> String {
    format!(
        "Your {} on {} was triggered and filled at Hyperliquid. Orbit couldn't read the price and size of the fill.",
        order_words(kind),
        coin_of(market)
    )
}

/// Cancelled or refused at the exchange without filling. Agent- and owner-read.
pub fn no_longer_open_sentence(kind: &str, market: &str) -> String {
    format!(
        "Your {} on {} is no longer open at Hyperliquid. It ended without filling.",
        order_words(kind),
        coin_of(market)
    )
}

/// Hyperliquid's own status for an order cancelled because its position was liquidated.
pub const LIQUIDATED_CANCELED: &str = "liquidatedCanceled";

/// Cancelled at the exchange because the position was liquidated. Agent- and owner-read.
pub fn liquidated_sentence(kind: &str, market: &str) -> String {
    format!(
        "Your {} on {} was cancelled at Hyperliquid when the position was liquidated.",
        order_words(kind),
        coin_of(market)
    )
}

/// What one check learned about one placed order.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Filled {
        fills: Vec<Value>,
        partly: bool,
    },
    /// `orderStatus` said filled; no fill of it was read.
    FilledUnread,
    NoLongerOpen {
        venue_status: String,
    },
}

/// The orders of `placed` that this read says something new about, from the fills and open
/// orders alone. Orders neither open nor filled here are returned in `ask`, oldest first, for an
/// `orderStatus` read.
pub fn from_reads(
    placed: &[Placed],
    fills: &Value,
    open_orders: &[Value],
    now_ms: u64,
) -> (Vec<(Placed, Vec<Value>, bool)>, Vec<Placed>) {
    let open: BTreeSet<u64> = open_orders
        .iter()
        .filter_map(|o| o["oid"].as_u64())
        .collect();
    let mut filled = Vec::new();
    let mut ask = Vec::new();
    for p in placed {
        let mine: Vec<Value> = fills
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| f["oid"].as_u64() == Some(p.oid))
            .cloned()
            .collect();
        let still_open = open.contains(&p.oid);
        if !mine.is_empty() {
            filled.push((p.clone(), mine, still_open));
            continue;
        }
        let settled = matches!(p.outcome.as_deref(), Some("filled" | "no_longer_open"));
        let due = p
            .status_checked_ms
            .is_none_or(|at| now_ms >= at.saturating_add(STATUS_RECHECK_MS));
        if !still_open
            && !settled
            && p.outcome.is_none()
            && due
            && now_ms >= p.placed_ms.saturating_add(SETTLE_MS)
        {
            ask.push(p.clone());
        }
    }
    ask.sort_by_key(|p| p.placed_ms);
    ask.truncate(STATUS_READS_PER_CHECK);
    (filled, ask)
}

/// What an `orderStatus` answer says. `None`: still open, triggered and working, unknown, or not
/// a shape Orbit knows; asked again after [`STATUS_RECHECK_MS`].
pub fn from_status(answer: &Value) -> Option<Outcome> {
    // Only a plain status name is read (and stored, agent-readable); anything else is not a shape Orbit knows.
    let s = answer["order"]["status"].as_str().filter(|s| {
        !s.is_empty() && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_alphanumeric())
    })?;
    match s {
        "filled" => Some(Outcome::FilledUnread),
        "open" | "triggered" => None,
        s if s.ends_with("anceled")
            || s.ends_with("ejected")
            || s == "rejected"
            || s == "scheduledCancel" =>
        {
            Some(Outcome::NoLongerOpen {
                venue_status: s.to_string(),
            })
        }
        _ => None,
    }
}

/// The placing row of a perp-order stop: the intent's first stop keeps the row it always had; a
/// stop placed in place of another gets a row of its own, by its order id.
pub fn perp_stop_row_id(intent_id: &str, replacing: Option<u64>, oid: u64) -> String {
    match replacing {
        None => format!("hl-perp-stop-{intent_id}"),
        Some(_) => format!("hl-perp-stop-{intent_id}-{oid}"),
    }
}

/// Mark the placing row of `old_oid` (a stop of intent `intent_id`) as replaced by `new_oid`. The row
/// stays open: whether that order filled is still read as for any other ([`record`]); only a plain
/// cancel of it, which is Orbit's own, is then recorded without a sentence. The row is found by its
/// order id, never as the newest row of the intent.
pub fn mark_replaced(store: &Mutex<IndexerStore>, intent_id: &str, old_oid: u64, new_oid: u64) {
    let guard = match store.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let Ok(rows) = guard.operations_of_kind(KIND) else {
        return;
    };
    let base = format!("hl-perp-stop-{intent_id}");
    for mut row in rows {
        if row.id != base && !row.id.starts_with(&format!("{base}-")) {
            continue;
        }
        let Ok(mut d) = serde_json::from_str::<Value>(&row.detail_json) else {
            continue;
        };
        if d["detail"]["oid"].as_u64() != Some(old_oid) || d.get("replaced_by").is_some() {
            continue;
        }
        d["replaced_by"] = json!(new_oid);
        row.detail_json = d.to_string();
        let _ = guard.record_operation(&row);
    }
}

/// Write one outcome: the order's fill row (for fills) and the placing row's `trigger_outcome`
/// and sentence. Idempotent: fills merge by trade id, and the same answer writes the same rows.
pub fn record(store: &Mutex<IndexerStore>, placed: &Placed, outcome: &Outcome, now_ms: u64) {
    let guard = match store.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let Ok(Some(mut row)) = guard.get_operation(&placed.op_id) else {
        return;
    };
    let now = i64::try_from(now_ms / 1000).unwrap_or(i64::MAX);
    let mut detail: Value = serde_json::from_str(&row.detail_json).unwrap_or_default();
    let fill_id = format!("{FILL_PREFIX}{}", placed.oid);
    // A stop Orbit replaced, ended by a plain cancel (Orbit's own): recorded as replaced, with no
    // sentence. A fill of it, or any other end the venue reports, is said as for any order.
    if let (Some(by), Outcome::NoLongerOpen { venue_status }) = (placed.replaced_by, outcome)
        && venue_status == "canceled"
    {
        let replaced = json!({"state": "replaced", "replaced_by": by,
                              "venue_status": venue_status, "status_checked_ms": now_ms});
        if detail["trigger_outcome"] != replaced {
            detail["trigger_outcome"] = replaced;
            row.detail_json = detail.to_string();
            let _ = guard.record_operation(&row);
        }
        return;
    }
    let (state, sentence) = match outcome {
        Outcome::Filled { fills, partly } => {
            let previous = guard.get_operation(&fill_id).ok().flatten();
            let prev_detail = previous
                .as_ref()
                .and_then(|r| serde_json::from_str::<Value>(&r.detail_json).ok());
            let new: Vec<&Value> = fills.iter().collect();
            let all = merged(prev_detail.as_ref().map(|d| &d["detail"]), &new);
            let Some(t) = totals(&all) else {
                return;
            };
            let sentence = fill_sentence(
                &placed.kind,
                &placed.market,
                &t,
                *partly,
                placed.quote.as_deref(),
            );
            let state = if *partly { "partly_filled" } else { "filled" };
            let created = previous.as_ref().map_or(now, |r| r.created_unix);
            let fill_row = OperationRow {
                id: fill_id.clone(),
                machine: row.machine.clone(),
                kind: KIND.into(),
                status: status::EXECUTED.into(),
                reason_code: Some(state.into()),
                reason: Some(sentence.clone()),
                remediation: None,
                tx_hash: None,
                created_unix: created,
                updated_unix: i64::try_from(t.last_ms / 1000).unwrap_or(now).max(created),
                detail_json: json!({
                    "label": sentence,
                    "detail": {"market": placed.market, "kind": placed.kind, "oid": placed.oid,
                               "placed_by": placed.op_id, "state": state, "size": t.size,
                               "average_price": t.price, "realised_pnl_usdc": t.realised,
                               "fees_usdc": t.fees, "last_fill_ms": t.last_ms, "fills": all},
                    "activity": {"category": "operations", "kind": KIND, "label": sentence,
                                 "chain": detail["activity"]["chain"], "detail": sentence,
                                 "transaction_url": Value::Null, "source": "operation"},
                })
                .to_string(),
            };
            let _ = guard.record_operation(&fill_row);
            (state, sentence)
        }
        Outcome::FilledUnread => (
            "filled",
            filled_unread_sentence(&placed.kind, &placed.market),
        ),
        Outcome::NoLongerOpen { venue_status } => (
            "no_longer_open",
            if venue_status == LIQUIDATED_CANCELED {
                liquidated_sentence(&placed.kind, &placed.market)
            } else {
                no_longer_open_sentence(&placed.kind, &placed.market)
            },
        ),
    };
    let mut outcome_json = json!({"state": state, "sentence": sentence});
    // Only an orderStatus answer carries when it was asked: a fill read again writes nothing new.
    if matches!(outcome, Outcome::Filled { .. }) {
        outcome_json["fill_operation"] = json!(fill_id);
    } else {
        outcome_json["status_checked_ms"] = json!(now_ms);
    }
    if let Outcome::NoLongerOpen { venue_status } = outcome {
        outcome_json["venue_status"] = json!(venue_status);
    }
    if detail["trigger_outcome"] == outcome_json {
        return;
    }
    detail["trigger_outcome"] = outcome_json;
    // The placing row keeps its time: the Activity timeline shows the placement when it happened,
    // and the fill row above is the event at the fill's time. A fill is said once, on its own row:
    // the placing row keeps its own reason and points at it (`trigger_outcome.fill_operation`).
    // An end without a fill row is said here, its only place.
    if !matches!(outcome, Outcome::Filled { .. }) {
        row.reason = Some(sentence);
    }
    row.detail_json = detail.to_string();
    let _ = guard.record_operation(&row);
}

/// Mark an `orderStatus` read that answered nothing new, so it is asked again only later.
pub fn record_asked(store: &Mutex<IndexerStore>, placed: &Placed, now_ms: u64) {
    let guard = match store.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let Ok(Some(mut row)) = guard.get_operation(&placed.op_id) else {
        return;
    };
    let mut detail: Value = serde_json::from_str(&row.detail_json).unwrap_or_default();
    detail["trigger_outcome"] = json!({"status_checked_ms": now_ms});
    row.detail_json = detail.to_string();
    let _ = guard.record_operation(&row);
}

#[cfg(test)]
#[path = "hl_protective_fills_tests.rs"]
mod tests;
