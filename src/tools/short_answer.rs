//! Short default answers for the largest reads, on the MCP wire only.
//!
//! `get_portfolio`, `get_market_context`, `list_actions`, `health_check` and
//! `package_health` answer short unless the call passes `detail: true`. The owner page and
//! Orbit's own internal calls call the tools directly and keep the full
//! answers.
//!
//! Rules every short form keeps:
//! - Anything wrong, partial, stale, missing or unreadable stays. Warnings are
//!   never dropped, and an unreadable value is never turned into a zero.
//! - Only positions read at zero are folded into a count with their ids: a
//!   confirmed zero, or a zero accounting value. A failed read
//!   (`accounting_read_failed`, `tracked_read_failed`) stays listed one by one.
//! - Each answer says what it left out, and how to get it, in `left_out`.
use serde_json::{Map, Value, json};

/// The tools that answer short by default.
pub(crate) const SHORT_TOOLS: &[&str] = &[
    "get_portfolio",
    "get_market_context",
    "list_actions",
    "health_check",
    "package_health",
];

pub(crate) const PORTFOLIO_LEFT_OUT: &str = "Short answer. Left out: positions read at zero (counted with their ids in zero_positions), evidence blocks, internal labels, package ids, the usual valuation source, who signed the rules, and exposure groups. Pass detail=true for the full answer.";

pub(crate) const MARKET_LEFT_OUT: &str = "Short answer. Left out: APR percentiles, sample counts, the 24h low and high, timestamps, the method text of the APR statistics, the figures behind exit_words, and feed endpoints and keys. Pass detail=true for the full answer.";

pub(crate) const ACTIONS_LEFT_OUT: &str = "Short answer. Actions are grouped by position in actions_by_position. Left out: accounting actions (counted in accounting_actions; pass kind=\"accounting\" to list them), parameter types and indexes, and the fixed explanations of kind and of what this list doesn't cover. Pass detail=true for the full answer.";

pub(crate) const HEALTH_LEFT_OUT: &str = "Short answer: what needs attention, and each wallet's root, module and gas state. Left out: permission details, contract addresses, build, fork and path details, fresh feeds and services that run normally; anything wrong found in them is listed in problems. Pass detail=true for the full answer.";

pub(crate) const PACKAGES_LEFT_OUT: &str = "Short answer: each package's state and everything found wrong. Left out: notes that aren't findings (named in notes_left_out), and the lists of evidence and of checks that weren't run, or can't run on this Orbit, which are counted. Pass detail=true for the full reports.";

/// The short form of `tool`'s full answer; `None` keeps the full answer (another
/// tool, or an answer that isn't the expected object).
pub(crate) fn shorten(
    tool: &str,
    args: Option<&Map<String, Value>>,
    full: &Value,
) -> Option<Value> {
    full.as_object()?;
    match tool {
        "get_portfolio" => portfolio(full),
        "get_market_context" => market_context(full),
        "list_actions" => {
            let kind = args.and_then(|a| a.get("kind")).and_then(Value::as_str);
            list_actions(full, kind)
        }
        "health_check" => health(full),
        "package_health" => packages(full),
        _ => None,
    }
}

// ─────────────────────────────── get_portfolio ───────────────────────────────

/// A humanized amount that is exactly zero. Anything else (a figure, "unverifiable", empty) is not.
fn is_zero_amount(v: Option<&Value>) -> bool {
    let Some(text) = v.and_then(Value::as_str) else {
        return false;
    };
    let digits = text.trim_start_matches('-');
    !digits.is_empty()
        && digits.chars().all(|c| c.is_ascii_digit() || c == '.')
        && digits.chars().any(|c| c.is_ascii_digit())
        && digits.chars().all(|c| c == '0' || c == '.')
}

/// Which zero count a position belongs to, or `None` when it stays listed.
fn zero_kind(p: &Value) -> Option<&'static str> {
    let evidence = p.get("holding_evidence")?;
    // Anything that could need attention keeps the entry.
    for key in ["pricing_issue", "collect", "unit"] {
        if p.get(key).is_some_and(|v| !v.is_null()) {
            return None;
        }
    }
    if !matches!(
        p["valuation_source"].as_str(),
        Some(crate::portfolio::VALUATION_ACCOUNTING | crate::portfolio::VALUATION_RECEIPT_TOKEN)
    ) {
        return None;
    }
    if !is_zero_amount(p.get("value")) {
        return None;
    }
    if p.get("quantity").is_some() && !is_zero_amount(p.get("quantity")) {
        return None;
    }
    match (evidence["state"].as_str(), evidence["source"].as_str()) {
        (Some("zero"), _) => Some("confirmed"),
        (Some("unknown"), Some("zero_accounting_value")) => Some("unconfirmed"),
        _ => None,
    }
}

/// One listed position without its internal fields.
fn short_position(p: &Value) -> Value {
    let mut p = p.clone();
    let Some(o) = p.as_object_mut() else {
        return p;
    };
    for key in [
        "label",
        "group_id",
        "last_accounted_block",
        "exposure_raw",
        "package_ids",
        "holding_id",
    ] {
        o.remove(key);
    }
    if o.get("description") == o.get("display_label") {
        o.remove("description");
    }
    let state = o.get("holding_evidence").map(|e| e["state"].clone());
    if state.as_ref().is_some_and(|s| s == "nonzero") {
        o.remove("holding_evidence");
    } else if let Some(e) = o.get_mut("holding_evidence").and_then(Value::as_object_mut) {
        e.remove("block");
    }
    if matches!(
        o.get("valuation_source").and_then(Value::as_str),
        Some(crate::portfolio::VALUATION_ACCOUNTING | crate::portfolio::VALUATION_RECEIPT_TOKEN)
    ) {
        o.remove("valuation_source");
    }
    if o.get("is_debt") == Some(&Value::Bool(false)) {
        o.remove("is_debt");
    }
    p
}

/// Who signed the rules and with which message: shown in full on request.
const SIGNATURE_FIELDS: &[&str] = &[
    "governance",
    "provenance",
    "activated_by",
    "activation_keccak",
];

/// One Safe's portfolio document, shortened in place.
fn portfolio_doc(doc: &mut Map<String, Value>) {
    if let Some(Value::Array(positions)) = doc.get("positions") {
        let (mut confirmed, mut unconfirmed, mut listed) = (Vec::new(), Vec::new(), Vec::new());
        for p in positions {
            match zero_kind(p) {
                Some("confirmed") => confirmed.push(p["position_id"].clone()),
                Some(_) => unconfirmed.push(p["position_id"].clone()),
                None => listed.push(short_position(p)),
            }
        }
        doc.insert("positions".into(), Value::Array(listed));
        if !confirmed.is_empty() || !unconfirmed.is_empty() {
            doc.insert(
                "zero_positions".into(),
                json!({
                    "confirmed_count": confirmed.len(),
                    "confirmed_ids": confirmed,
                    "valued_zero_not_confirmed_count": unconfirmed.len(),
                    "valued_zero_not_confirmed_ids": unconfirmed,
                }),
            );
        }
    }
    doc.remove("exposure_groups");
    if let Some(policy) = doc.get_mut("policy").and_then(Value::as_object_mut) {
        for key in SIGNATURE_FIELDS {
            policy.remove(*key);
        }
    }
}

fn portfolio(full: &Value) -> Option<Value> {
    let mut short = full.clone();
    let o = short.as_object_mut()?;
    if let Some(Value::Array(safes)) = o.get_mut("safes") {
        // Every Safe: an error entry has no positions and stays as it is.
        for entry in safes.iter_mut() {
            if let Some(doc) = entry.as_object_mut()
                && doc.contains_key("positions")
            {
                portfolio_doc(doc);
            }
        }
        if let Some(global) = o.get_mut("global").and_then(Value::as_object_mut) {
            global.remove("deployments");
            // For what_changed; what wasn't read stays.
            global.remove("perp_positions_read");
        }
    } else if o.contains_key("positions") {
        o.remove("perp_positions_read");
        portfolio_doc(o);
    } else {
        return None;
    }
    o.insert("left_out".into(), json!(PORTFOLIO_LEFT_OUT));
    Some(short)
}

// ──────────────────────────── get_market_context ─────────────────────────────

fn market_position(p: &mut Map<String, Value>) {
    p.remove("as_of");
    // Said only when it matters.
    if p.get("age_known") == Some(&Value::Bool(true)) {
        p.remove("age_known");
    }
    if p.get("self_issued") == Some(&Value::Bool(false)) {
        p.remove("self_issued");
    }
    if p.get("self_issued_duty").is_some_and(Value::is_null) {
        p.remove("self_issued_duty");
    }
    // Deposits closed stays; open or unknown capacity is the usual case.
    if p.get("capacity").map(|c| &c["deposit_open"]) != Some(&Value::Bool(false)) {
        p.remove("capacity");
    }
    // The sentence says the same as these figures.
    p.remove("exit_queue");
    p.remove("exit_mix");
    for key in ["exit_words", "exit_minimum_note"] {
        if p.get(key).is_some_and(Value::is_null) {
            p.remove(key);
        }
    }
    if let Some(apr) = p.get_mut("apr").and_then(Value::as_object_mut) {
        apr.remove("methodology_url");
        // Fees not included stays.
        if apr.get("net_of_fees") == Some(&Value::Bool(true)) {
            apr.remove("net_of_fees");
        }
    }
    if let Some(stats) = p.get_mut("apr_stats").and_then(Value::as_object_mut) {
        stats.remove("methodology");
        if let Some(windows) = stats.get_mut("windows").and_then(Value::as_object_mut) {
            for (name, w) in windows.iter_mut() {
                let Some(w) = w.as_object_mut() else { continue };
                // The mean of every window; low and high except for the 24h window.
                let keep: &[&str] = if name == "24h" {
                    &["mean_bps"]
                } else {
                    &["mean_bps", "min_bps", "max_bps"]
                };
                w.retain(|k, _| keep.contains(&k.as_str()));
            }
        }
    }
}

fn market_context(full: &Value) -> Option<Value> {
    let mut short = full.clone();
    let o = short.as_object_mut()?;
    let Some(Value::Array(feeds)) = o.get_mut("package_feeds") else {
        // No feed configured: the answer is already short.
        return None;
    };
    for feed in feeds.iter_mut() {
        let Some(f) = feed.as_object_mut() else {
            continue;
        };
        for key in ["curator_pubkey", "endpoint"] {
            f.remove(key);
        }
        // The same figure as feed_age_seconds.
        if f.get("last_usable_data_age_s") == f.get("feed_age_seconds") {
            f.remove("last_usable_data_age_s");
        }
        if let Some(Value::Array(positions)) = f.get_mut("positions") {
            for p in positions.iter_mut() {
                if let Some(p) = p.as_object_mut() {
                    market_position(p);
                }
            }
        }
    }
    o.remove("source");
    o.remove("content_only_note");
    o.insert("left_out".into(), json!(MARKET_LEFT_OUT));
    Some(short)
}

// ──────────────────────────────── list_actions ───────────────────────────────

fn list_actions(full: &Value, kind_filter: Option<&str>) -> Option<Value> {
    let mut short = full.clone();
    let o = short.as_object_mut()?;
    let Some(Value::Array(actions)) = o.remove("actions") else {
        return None;
    };
    // Asked for by kind: the caller wants those entries, accounting included.
    let fold_accounting = kind_filter.is_none();
    let mut accounting = 0usize;
    // Grouped by position, so each position id is written once.
    let mut by_position: Vec<(Value, Vec<Value>)> = Vec::new();
    for a in actions {
        if fold_accounting && a["kind"] == "accounting" {
            accounting += 1;
            continue;
        }
        let mut entry = Map::new();
        for key in ["qualified_name", "kind", "amount_unit", "claims_rewards"] {
            if let Some(v) = a.get(key) {
                entry.insert(key.into(), v.clone());
            }
        }
        let params: Vec<Value> = a["params"]
            .as_array()
            .map(|ps| ps.iter().map(|p| p["name"].clone()).collect())
            .unwrap_or_default();
        entry.insert("params".into(), Value::Array(params));
        let pid = a.get("position_id").cloned().unwrap_or(Value::Null);
        match by_position.iter_mut().find(|(p, _)| *p == pid) {
            Some((_, list)) => list.push(Value::Object(entry)),
            None => by_position.push((pid, vec![Value::Object(entry)])),
        }
    }
    let grouped: Vec<Value> = by_position
        .into_iter()
        .map(|(pid, list)| json!({"position_id": pid, "actions": list}))
        .collect();
    o.insert("actions_by_position".into(), Value::Array(grouped));
    if fold_accounting {
        o.insert("accounting_actions".into(), json!(accounting));
    }
    // `amount_units` stays: it says how every amount is read.
    o.remove("kind_meaning");
    o.remove("not_listed_here");
    o.insert("left_out".into(), json!(ACTIONS_LEFT_OUT));
    Some(short)
}

// ─────────────────────────────── package_health ──────────────────────────────

/// The lists of a layer that say nothing about what was found or couldn't be checked.
const COUNTED: &[&str] = &["not_run", "not_checked_here", "evidence"];

/// Each package's report as it is, except: the lists in [`COUNTED`] are counted, and issues that
/// are notes, not findings, are named by their code. A list nobody named here stays.
fn packages(full: &Value) -> Option<Value> {
    let mut short = full.clone();
    let o = short.as_object_mut()?;
    for package in o.get_mut("packages")?.as_array_mut()? {
        let Some(layers) = package["report"]["layers"].as_object_mut() else {
            continue;
        };
        for layer in layers.values_mut() {
            let Some(layer) = layer.as_object_mut() else {
                continue;
            };
            for key in COUNTED {
                if let Some(value) = layer.get_mut(*key)
                    && let Some(n) = value.as_array().map(Vec::len)
                {
                    *value = json!({ "count": n });
                }
            }
            let Some(issues) = layer.get_mut("issues").and_then(Value::as_array_mut) else {
                continue;
            };
            let notes: std::collections::BTreeSet<String> = issues
                .iter()
                .filter(|i| is_note(i))
                .filter_map(|i| i["code"].as_str().map(str::to_owned))
                .collect();
            issues.retain(|i| !is_note(i));
            if !notes.is_empty() {
                layer.insert("notes_left_out".into(), json!(notes));
            }
        }
    }
    o.insert("left_out".into(), json!(PACKAGES_LEFT_OUT));
    Some(short)
}

/// An issue that only informs. Anything hard, a warning, or an unknown code stays.
fn is_note(issue: &Value) -> bool {
    issue["severity"] == "info"
        && issue["code"].as_str().is_some_and(|c| {
            c != "coverage_missing" && crate::packages::audit::INFORMATIONAL_INFO_CODES.contains(&c)
        })
}

// ──────────────────────────────── health_check ───────────────────────────────

/// A short name for an array element: the wallet, network, service or package it is about.
fn element_name(v: &Value, index: usize) -> String {
    for key in [
        "name",
        "safe",
        "service",
        "package_id",
        "chain",
        "role",
        "what",
    ] {
        if let Some(s) = v.get(key).and_then(Value::as_str) {
            return s.to_string();
        }
    }
    index.to_string()
}

/// Statuses that say something is wrong, wherever they appear.
const BAD_STATUS: &[&str] = &[
    "fail",
    "failed",
    "error",
    "stale",
    "stopped",
    "dead",
    "damaged",
    "unreadable",
    "unverifiable",
    "could_not_check",
    "refused",
    "stuck",
    "unknown",
    "not_readable",
    "unavailable",
    "no_data_here",
];

/// Signals of a problem in one object: (key, value) pairs worth reporting.
fn signals(o: &Map<String, Value>) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    for (k, v) in o {
        let bad = match (k.as_str(), v) {
            ("error" | "last_error" | "read_error", v) => {
                !v.is_null() && v != "" && v != &json!([]) && v != &json!({})
            }
            (
                "status" | "state" | "root_matches" | "past_activity" | "past_balances",
                Value::String(s),
            ) => BAD_STATUS.contains(&s.as_str()),
            (
                "ok"
                | "healthy"
                | "sufficient"
                | "configured"
                | "wallet_built"
                | "usable_here"
                | "loaded_digest_matches_disk"
                | "root_matches"
                | "module_enabled",
                Value::Bool(false),
            ) => true,
            ("stale" | "low" | "partial", Value::Bool(true)) => true,
            _ => false,
        };
        if bad {
            out.push((k.clone(), v.clone()));
        }
    }
    out
}

/// Every problem under `v` at `path`, outside the paths the short answer keeps whole.
fn find_problems(path: &str, v: &Value, kept: &dyn Fn(&str) -> bool, out: &mut Vec<Value>) {
    if kept(path) {
        return;
    }
    match v {
        Value::Object(o) => {
            let found = signals(o);
            if !found.is_empty() {
                let mut entry = Map::new();
                entry.insert("where".into(), json!(path));
                for (k, val) in found {
                    entry.insert(k, val);
                }
                // The object's own words for it, when it has them.
                for key in ["reason", "note", "message", "action"] {
                    if let Some(s) = o.get(key).filter(|s| s.is_string()) {
                        entry.insert(key.into(), s.clone());
                    }
                }
                out.push(Value::Object(entry));
            }
            for (k, child) in o {
                if child.is_object() || child.is_array() {
                    let p = if path.is_empty() {
                        k.clone()
                    } else {
                        format!("{path}.{k}")
                    };
                    find_problems(&p, child, kept, out);
                }
            }
        }
        Value::Array(items) => {
            for (i, child) in items.iter().enumerate() {
                find_problems(
                    &format!("{path}[{}]", element_name(child, i)),
                    child,
                    kept,
                    out,
                );
            }
        }
        _ => {}
    }
}

/// One gas wallet (operator or guardian): its balance, floor and state, without the address and the basis text.
fn gas_role(r: &Value) -> Value {
    let Some(o) = r.as_object() else {
        return r.clone();
    };
    let mut out = Map::new();
    for (k, v) in o {
        let keep = matches!(
            k.as_str(),
            "balance_base_units" | "floor_base_units" | "low" | "sufficient"
        ) || k.starts_with("next")
            || (matches!(
                k.as_str(),
                "error" | "action" | "reserve_advisory" | "agent_next"
            ) && !v.is_null());
        if keep {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

fn gas(g: &Value) -> Value {
    let Some(o) = g.as_object() else {
        return g.clone();
    };
    let mut out = Map::new();
    for key in ["native_unit", "native_decimals"] {
        if let Some(v) = o.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    if let Some(e) = o.get("error").filter(|e| !e.is_null()) {
        out.insert("error".into(), e.clone());
    }
    for role in ["operator", "guardian"] {
        if let Some(r) = o.get(role) {
            out.insert(role.into(), gas_role(r));
        }
    }
    // Any other wallet-like entry with a balance (a Hyperliquid spot gas line, say).
    for (k, v) in o {
        if !out.contains_key(k) && v.get("balance").is_some() && v.get("low").is_some() {
            out.insert(k.clone(), gas_role(v));
        }
    }
    // A top-up for this wallet that the Safe can't pay for right now.
    if let Some(Value::Array(rows)) = o.get("refill_affordability") {
        let short: Vec<Value> = rows
            .iter()
            .filter(|r| r["sufficient_wrapped_balance"] == false && !r["role"].is_null())
            .map(|r| {
                json!({
                    "role": r["role"],
                    "sufficient_wrapped_balance": false,
                    "shortfall_base_units": r["shortfall_base_units"],
                })
            })
            .collect();
        if !short.is_empty() {
            out.insert("top_up_short".into(), Value::Array(short));
        }
    }
    Value::Object(out)
}

/// Machine fields kept as they are, when present.
const MACHINE_KEEP: &[&str] = &[
    "name",
    "chain",
    "module_enabled",
    "root_matches",
    "root_state",
    "guardian_move",
    "past_activity_stuck",
    "past_activity_catch_up",
    "older_transfers",
    "past_balances",
    "history_start",
    "history_start_check",
];

fn health_machine(m: &Value) -> Value {
    let Some(o) = m.as_object() else {
        return m.clone();
    };
    let mut out = Map::new();
    for key in MACHINE_KEEP {
        if let Some(v) = o.get(*key) {
            out.insert((*key).into(), v.clone());
        }
    }
    if o.get("root_state").and_then(Value::as_str) != Some("matched")
        && let Some(note) = o.get("root_state_note")
    {
        out.insert("root_state_note".into(), note.clone());
    }
    if let Some(p) = o.get("past_activity").filter(|p| *p != "readable") {
        out.insert("past_activity".into(), p.clone());
    }
    if let Some(g) = o.get("gas_status") {
        out.insert("gas".into(), gas(g));
    }
    Value::Object(out)
}

/// Top-level fields kept as they are, when present and not empty.
const HEALTH_KEEP: &[&str] = &[
    "version",
    "blocking",
    "execution_paused",
    "connections_not_used",
    "packages_needing_recheck",
    "position_database",
    "renewal",
    "rules_advisories",
    "hyperliquid",
];

/// Reliability fields kept as they are, when not empty.
const RELIABILITY_KEEP: &[&str] = &[
    "incomplete_operations",
    "unclaimed_cctp_burns",
    "bridge_transfers",
    "network_check_unconfirmed",
    "terms_acceptance",
];

fn non_empty(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => true,
    }
}

fn health(full: &Value) -> Option<Value> {
    let o = full.as_object()?;
    o.get("machines")?;
    let mut short = Map::new();
    for key in HEALTH_KEEP {
        if let Some(v) = o.get(*key).filter(|v| *key == "blocking" || non_empty(v)) {
            short.insert((*key).into(), v.clone());
        }
    }
    let r = o.get("reliability").unwrap_or(&Value::Null);
    let mut reliability = Map::new();
    for key in RELIABILITY_KEEP {
        if let Some(v) = r.get(*key).filter(|v| non_empty(v) && **v != json!(0)) {
            reliability.insert((*key).into(), v.clone());
        }
    }
    // A service whose heartbeat is stale or that carries a note.
    let heartbeats: Vec<Value> = r["heartbeats"]
        .as_array()
        .map(|hs| {
            hs.iter()
                .filter(|h| {
                    h["stale"] == true
                        || [
                            "version_note",
                            "supervisor_note",
                            "restart_pending_note",
                            "restart_not_finished_note",
                            "fix",
                        ]
                        .iter()
                        .any(|k| h.get(*k).is_some_and(non_empty))
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if !heartbeats.is_empty() {
        reliability.insert("heartbeats".into(), Value::Array(heartbeats));
    }
    // A Safe with deposits or withdrawals not checked for loss.
    let loss: Vec<Value> = r["loss_check"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter(|row| {
                    !row["note"].is_null()
                        || row["orbit_unchecked"].as_u64().is_some_and(|n| n > 0)
                        || row["watchdog_unchecked"].as_u64().is_some_and(|n| n > 0)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if !loss.is_empty() {
        reliability.insert("loss_check".into(), Value::Array(loss));
    }
    if !reliability.is_empty() {
        short.insert("reliability".into(), Value::Object(reliability));
    }
    let machines: Vec<Value> = o
        .get("machines")
        .and_then(Value::as_array)
        .map(|ms| ms.iter().map(health_machine).collect())
        .unwrap_or_default();
    short.insert("machines".into(), Value::Array(machines));
    // Feeds that are not fresh, each with its Safe and package.
    let feeds: Vec<Value> = o
        .get("feeds")
        .and_then(Value::as_array)
        .map(|fs| {
            fs.iter()
                .filter(|f| f["status"] != "fresh")
                .map(|f| match f.as_object() {
                    // An empty reading stays visible through `status`.
                    Some(fo) => Value::Object(
                        fo.iter()
                            .filter(|(_, v)| !v.is_null())
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect(),
                    ),
                    None => f.clone(),
                })
                .collect()
        })
        .unwrap_or_default();
    if !feeds.is_empty() {
        short.insert("feeds_not_fresh".into(), Value::Array(feeds));
    }
    // Anything wrong in the parts left out, with where it is.
    let kept = |path: &str| -> bool {
        let top = path.split(['.', '[']).next().unwrap_or_default();
        if HEALTH_KEEP.contains(&top) || top == "feeds" {
            return true;
        }
        if let Some(rest) = path.strip_prefix("reliability.") {
            let key = rest.split(['.', '[']).next().unwrap_or_default();
            return RELIABILITY_KEEP.contains(&key) || key == "heartbeats" || key == "loss_check";
        }
        // A machine's kept fields and its two gas wallets.
        if let Some(rest) = path.strip_prefix("machines[")
            && let Some((_, field)) = rest.split_once("].")
        {
            let key = field.split(['.', '[']).next().unwrap_or_default();
            return MACHINE_KEEP.contains(&key)
                || field.starts_with("gas_status.operator")
                || field.starts_with("gas_status.guardian");
        }
        false
    };
    let mut problems = Vec::new();
    for (k, v) in o {
        let mut wrapped = Map::new();
        wrapped.insert(k.clone(), v.clone());
        // The machine row itself (root, module, past activity) is in the short answer.
        if k == "machines" {
            if let Value::Array(ms) = v {
                for (i, m) in ms.iter().enumerate() {
                    let base = format!("machines[{}]", element_name(m, i));
                    if let Some(mo) = m.as_object() {
                        for (field, child) in mo {
                            if child.is_object() || child.is_array() {
                                find_problems(
                                    &format!("{base}.{field}"),
                                    child,
                                    &kept,
                                    &mut problems,
                                );
                            }
                        }
                    }
                }
            }
            continue;
        }
        if v.is_object() || v.is_array() {
            find_problems(k, v, &kept, &mut problems);
        } else if let Some((key, val)) = signals(&wrapped).into_iter().next() {
            // A top-level flag (a signer not configured is inside `signer`, so this is rare).
            if !HEALTH_KEEP.contains(&key.as_str()) {
                problems.push(json!({"where": key, "value": val}));
            }
        }
    }
    short.insert("problems".into(), Value::Array(problems));
    short.insert("left_out".into(), json!(HEALTH_LEFT_OUT));
    Some(Value::Object(short))
}

#[cfg(test)]
#[path = "short_answer_tests.rs"]
mod tests;
