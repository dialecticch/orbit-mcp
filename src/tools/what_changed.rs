//! One call for "what changed since my last check".
//!
//! It reads the fleet portfolio (the saved reading when it is fresh enough,
//! as `get_portfolio` does), lists the operations since the last check, and
//! compares with what the last check saw. Orbit states the facts and sets no
//! threshold of its own: `full_look_because` names the facts that mean the
//! whole answer deserves reading, whatever changed.

use std::collections::BTreeMap;

use rmcp::{
    ErrorData as McpError,
    model::{CallToolResult, Content, RawContent},
    tool, tool_router,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{GetPortfolioArgs, Service, json_pretty};

const FILE: &str = "last-check.json";

/// How many operations one answer lists; a page bound, not a decision rule.
const OPS_PAGE: u32 = 50;

/// How far back unfinished operations are looked for, as
/// `list_incomplete_operations` does by default.
const UNFINISHED_LOOKBACK_S: i64 = 14 * 86_400;

pub(crate) const NOTE: &str = "No change since the last check doesn't mean there is nothing to do. Orbit only compares facts; read full_look_because and decide what they call for.";

pub(crate) const NOT_COVERED: &str =
    "Gas, renewals and how much of a signed limit is used aren't part of this answer.";

pub(crate) const HL_NOTE: &str = "Orders sent through Orbit are operations, and so are the fills of the stop-losses and take-profits it placed. Other Hyperliquid orders and fills aren't. perp_changes shows what changed in positions and stops, and for a position that is gone, how it was closed.";

/// One open perp as a check saw it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Perp {
    pub signed_size: String,
    pub stop: String,
}

/// What one check saw, kept in `last-check.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    pub at: i64,
    pub nav: Option<String>,
    #[serde(default)]
    pub per_safe: BTreeMap<String, String>,
    /// `safe|coin` -> the perp.
    #[serde(default)]
    pub perps: BTreeMap<String, Perp>,
    /// `safe|coin` -> when that position was read (ms).
    #[serde(default)]
    pub perp_read_ms: BTreeMap<String, u64>,
    /// `safe|dex` where the perp positions were read in full.
    #[serde(default)]
    pub perps_read: Vec<String>,
    pub paused: Option<bool>,
    #[serde(default)]
    pub unread: Vec<String>,
    #[serde(default)]
    pub partial: bool,
    /// The wallets this check's total leaves out, as the portfolio answer names them. Not kept.
    #[serde(skip)]
    pub left_out: Vec<Value>,
    #[serde(default)]
    pub protection_stopped: bool,
    pub data_age_seconds: Option<i64>,
}

/// One operation, as the answer lists it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Op {
    pub id: String,
    pub safe: String,
    pub kind: String,
    pub status: String,
    pub tx_hash: Option<String>,
    pub updated_unix: i64,
}

impl From<&crate::indexer::store::OperationRow> for Op {
    fn from(o: &crate::indexer::store::OperationRow) -> Self {
        Op {
            id: o.id.clone(),
            safe: o.machine.clone(),
            kind: o.kind.clone(),
            status: o.status.clone(),
            tx_hash: o.tx_hash.clone(),
            updated_unix: o.updated_unix,
        }
    }
}

/// What a check sees in the fleet portfolio answer (`get_portfolio` with
/// safe `*`).
pub(crate) fn snapshot(portfolio: &Value, at: i64) -> Snapshot {
    let global = &portfolio["global"];
    let text = |v: &Value| v.as_str().map(str::to_string);
    let mut per_safe = BTreeMap::new();
    let mut age: Option<i64> = None;
    for row in global["nav"]["per_safe"].as_array().into_iter().flatten() {
        if let (Some(safe), Some(nav)) = (row["safe"].as_str(), row["nav"].as_str()) {
            per_safe.insert(safe.to_string(), nav.to_string());
        }
        if let Some(a) = row["data_age_seconds"].as_i64() {
            age = Some(age.map_or(a, |m| m.max(a)));
        }
    }
    let mut perps = BTreeMap::new();
    let mut perp_read_ms = BTreeMap::new();
    for row in global["perp_stops"].as_array().into_iter().flatten() {
        let (Some(safe), Some(coin)) = (row["safe"].as_str(), row["coin"].as_str()) else {
            continue;
        };
        if let Some(ms) = row["read_at_ms"].as_u64() {
            perp_read_ms.insert(format!("{safe}|{coin}"), ms);
        }
        perps.insert(
            format!("{safe}|{coin}"),
            Perp {
                signed_size: text(&row["signed_size"]).unwrap_or_default(),
                stop: text(&row["stop"]).unwrap_or_default(),
            },
        );
    }
    let mut unread: Vec<String> = portfolio["safes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| !d["error"].is_null())
        .filter_map(|d| text(&d["safe"]))
        .collect();
    // No portfolio answer at all: nothing was read.
    if global.is_null() {
        unread.push("*".into());
    }
    unread.sort();
    Snapshot {
        at,
        nav: text(&global["nav"]["amount"]),
        per_safe,
        perps,
        perp_read_ms,
        perps_read: global["perp_positions_read"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                Some(format!(
                    "{}|{}",
                    r["safe"].as_str()?,
                    r["perp_dex"].as_str()?
                ))
            })
            .collect(),
        paused: global["execution_paused"].as_bool(),
        unread,
        partial: global["partial"].as_bool() == Some(true)
            || global["core"]["partial"].as_bool() == Some(true),
        left_out: global["left_out"].as_array().cloned().unwrap_or_default(),
        protection_stopped: !global["protection_note"].is_null(),
        data_age_seconds: age,
    }
}

/// The facts that call for reading the whole answer, as codes.
pub(crate) fn full_look_because(
    prev: Option<&Snapshot>,
    now: &Snapshot,
    unfinished: &[Op],
) -> Vec<&'static str> {
    let mut why = vec![];
    if prev.is_none() {
        why.push("no_earlier_check");
    }
    if now.paused != Some(false) {
        why.push(if now.paused.is_some() {
            "paused"
        } else {
            "pause_unreadable"
        });
    }
    if now.perps.values().any(|p| p.stop != "protected") {
        why.push("perp_without_full_stop");
    }
    if !now.unread.is_empty() {
        why.push("safe_unreadable");
    }
    if now.partial {
        why.push("partial_read");
    }
    if now.protection_stopped {
        why.push("protection_stopped");
    }
    if !unfinished.is_empty() {
        why.push("unfinished_operation");
    }
    why
}

/// How a perp that isn't in this reading any more was closed. An incomplete reading doesn't show
/// that it is gone, whatever the record says. A closing from before the reading it was last seen in
/// was another position's.
fn how_closed(
    prev: &Snapshot,
    now: &Snapshot,
    safe: &str,
    coin: &str,
    closed: &BTreeMap<String, Vec<crate::hl_closed::Closed>>,
) -> Value {
    let dex = super::read_tools::perp_dex_of(coin);
    if now.partial || !now.unread.is_empty() || !now.perps_read.contains(&format!("{safe}|{dex}")) {
        return json!({
            "how": "cant_tell",
            "words": "Not everything was read just now, so Orbit can't say whether it is gone.",
        });
    }
    let seen_ms = prev
        .perp_read_ms
        .get(&format!("{safe}|{coin}"))
        .copied()
        .unwrap_or_else(|| u64::try_from(prev.at).unwrap_or(0).saturating_mul(1000));
    closed
        .get(safe)
        .and_then(|all| crate::hl_closed::since(all, coin, seen_ms))
        .map_or_else(
            || {
                json!({
                    "how": "cant_tell",
                    "words": "Orbit has no record of how it was closed. If it closed only minutes ago, ask again shortly.",
                })
            },
            |c| c.shown(safe),
        )
}

/// The answer, from the last check (if any), this one, and the operations.
pub(crate) fn answer(
    prev: Option<&Snapshot>,
    now: &Snapshot,
    since: &[Op],
    more_since: bool,
    unfinished: &[Op],
    perp_rows: Value,
    closed: &BTreeMap<String, Vec<crate::hl_closed::Closed>>,
) -> Value {
    let when = |t: i64| {
        chrono::DateTime::<chrono::Utc>::from_timestamp(t, 0)
            .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
    };
    let mut safes: Vec<&String> = now.per_safe.keys().collect();
    if let Some(p) = prev {
        safes.extend(p.per_safe.keys());
    }
    safes.sort();
    safes.dedup();
    let safe_values: Vec<Value> = safes
        .iter()
        .map(|s| {
            json!({
                "safe": s,
                "then": prev.and_then(|p| p.per_safe.get(*s)),
                "now": now.per_safe.get(*s),
            })
        })
        .collect();
    let mut keys: Vec<&String> = now.perps.keys().collect();
    if let Some(p) = prev {
        keys.extend(p.perps.keys());
    }
    keys.sort();
    keys.dedup();
    let perp_changes: Vec<Value> = keys
        .into_iter()
        .filter_map(|k| {
            let then = prev.and_then(|p| p.perps.get(k));
            let cur = now.perps.get(k);
            (prev.is_some() && then != cur).then(|| {
                let (safe, coin) = k.split_once('|').unwrap_or((k, ""));
                let mut row = json!({ "safe": safe, "coin": coin, "then": then, "now": cur });
                if let (Some(p), Some(_), None) = (prev, then, cur) {
                    row["closed"] = how_closed(p, now, safe, coin, closed);
                }
                row
            })
        })
        .collect();
    let value_changed = prev.is_some_and(|p| p.nav != now.nav || p.per_safe != now.per_safe);
    let pause_changed = prev.is_some_and(|p| p.paused != now.paused);
    let changed = prev.is_some()
        && (value_changed || pause_changed || !perp_changes.is_empty() || !since.is_empty());
    // A gap in the total is `partial` too; said here as well, so neither stands on the other.
    let left_out_empty = now.left_out.iter().all(|l| l["holds"] == "nothing_found");
    let everything_read = left_out_empty
        && now.unread.is_empty()
        && !now.partial
        && now.perps.values().all(|p| p.stop != "cant_tell");
    json!({
        "checked_at": when(now.at),
        "last_check": prev.and_then(|p| when(p.at)),
        "changed": changed,
        "everything_read": everything_read,
        "unread_safes": now.unread,
        "left_out_safes": now.left_out,
        "value": {
            "then": prev.and_then(|p| p.nav.clone()),
            "now": now.nav,
            "safes": safe_values,
        },
        "operations_since_last_check": since,
        "more_operations": more_since,
        "unfinished_operations": unfinished,
        "perps": perp_rows,
        "perp_changes": perp_changes,
        "execution_paused": now.paused,
        "pause_changed": pause_changed,
        "data_age_seconds": now.data_age_seconds,
        "full_look_because": full_look_because(prev, now, unfinished),
        "note": NOTE,
        "hyperliquid_note": HL_NOTE,
        "not_covered": NOT_COVERED,
    })
}

pub(crate) fn load(state_dir: &std::path::Path) -> Option<Snapshot> {
    std::fs::read(state_dir.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
}

pub(crate) fn save(state_dir: &std::path::Path, s: &Snapshot) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(state_dir)?;
    std::io::Write::write_all(&mut tmp, serde_json::to_string_pretty(s)?.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(state_dir.join(FILE)).map_err(|e| e.error)?;
    Ok(())
}

#[tool_router(router = what_changed_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ, plus one local file. What changed since the last what_changed call: value then and now, operations since, open perps with their stop state and what changed in them, the pause, data age, and whether everything was read. full_look_because names the facts that call for reading the whole answer. No change doesn't mean nothing to do."
    )]
    pub(crate) async fn what_changed(&self) -> Result<CallToolResult, McpError> {
        let res = self
            .get_portfolio_within(
                GetPortfolioArgs {
                    machine: Some("*".into()),
                    fresh: false,
                    tokens: None,
                    saved_only: false,
                    detail: Some(true),
                },
                super::read_tools::PORTFOLIO_CALL_DEADLINE,
            )
            .await?;
        let portfolio: Value = res
            .content
            .first()
            .and_then(|c| match &c.raw {
                RawContent::Text(t) => serde_json::from_str(&t.text).ok(),
                _ => None,
            })
            .unwrap_or_default();
        let now_unix = chrono::Utc::now().timestamp();
        let now = snapshot(&portfolio, now_unix);
        let state = self.state_dir();
        let prev = load(&state);
        let page = |since: i64, incomplete_only: bool| {
            self.inner
                .indexer
                .lock()
                .unwrap()
                .operations_page(crate::indexer::store::OperationQuery {
                    since,
                    limit: OPS_PAGE + 1,
                    incomplete_only,
                    ..Default::default()
                })
                .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))
        };
        let mut since: Vec<Op> = match &prev {
            Some(p) => page(p.at, false)?.iter().map(Op::from).collect(),
            None => vec![],
        };
        let more_since = since.len() > OPS_PAGE as usize;
        since.truncate(OPS_PAGE as usize);
        let mut unfinished: Vec<Op> = page(now_unix - UNFINISHED_LOOKBACK_S, true)?
            .iter()
            .map(Op::from)
            .collect();
        unfinished.truncate(OPS_PAGE as usize);
        let closed = self
            .settings()
            .machines
            .iter()
            .map(|(name, cfg)| (name.clone(), crate::hl_closed::load(&state, cfg.safe)))
            .collect();
        let out = answer(
            prev.as_ref(),
            &now,
            &since,
            more_since,
            &unfinished,
            portfolio["global"]["perp_stops"].clone(),
            &closed,
        );
        // A check that read nothing isn't kept, and one that couldn't be
        // recorded still answers: the next compares with the last kept check.
        if !portfolio["global"].is_null() {
            let _ = save(&state, &now);
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &out,
        ))]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn portfolio(nav: &str, stop: &str, paused: bool) -> Value {
        json!({
            "safes": [{"safe": "base"}],
            "global": {
                "nav": {"amount": nav, "per_safe": [{"safe": "base", "nav": nav, "data_age_seconds": 30}]},
                "perp_stops": [{"safe": "base", "coin": "ETH", "signed_size": "1.0", "stop": stop, "stop_words": "x"}],
                "execution_paused": paused,
            },
        })
    }

    fn none() -> BTreeMap<String, Vec<crate::hl_closed::Closed>> {
        BTreeMap::new()
    }

    /// A perp that is gone says how it was closed, that nothing is known, or that the reading was
    /// too incomplete to say it is gone.
    #[test]
    fn a_perp_that_is_gone_says_how_it_was_closed() {
        let prev = snapshot(&portfolio("100.00", "protected", false), 1_000);
        let mut p = portfolio("100.00", "protected", false);
        p["global"]["perp_stops"] = json!([]);
        p["global"]["perp_positions_read"] = json!([{"safe": "base", "perp_dex": ""}]);
        let now = snapshot(&p, 2_000);
        let closed = BTreeMap::from([(
            "base".to_owned(),
            vec![crate::hl_closed::Closed {
                coin: "ETH".into(),
                closed_ms: 1_500_000,
                how: crate::hl_closed::How::StopLoss,
                oid: Some(1),
                tid: Some(1),
                excess: false,
            }],
        )]);
        let how = |now: &Snapshot, closed: &BTreeMap<_, _>| {
            let out = answer(Some(&prev), now, &[], false, &[], json!([]), closed);
            out["perp_changes"][0]["closed"].clone()
        };
        let told = how(&now, &closed);
        assert_eq!(told["how"], "stop_loss");
        assert_eq!(told["words"], "The stop-loss Orbit placed closed it.");
        assert_eq!(how(&now, &none())["how"], "cant_tell");
        // An older closing was another position's: this one was read as open after it.
        let mut later = prev.clone();
        later.perp_read_ms.insert("base|ETH".into(), 1_500_001);
        let out = answer(Some(&later), &now, &[], false, &[], json!([]), &closed);
        assert_eq!(out["perp_changes"][0]["closed"]["how"], "cant_tell");
        // Seen in a reading older than the check that kept it.
        later.at = 1_600;
        later.perp_read_ms.insert("base|ETH".into(), 1_499_999);
        let out = answer(Some(&later), &now, &[], false, &[], json!([]), &closed);
        assert_eq!(out["perp_changes"][0]["closed"]["how"], "stop_loss");
        // Not read: the record says nothing, as it may be open again.
        for (field, value) in [
            ("partial", json!(true)),
            // The market is missing from the reading altogether.
            ("perp_positions_read", json!([])),
        ] {
            let mut p = p.clone();
            p["global"][field] = value;
            let told = how(&snapshot(&p, 2_000), &closed);
            assert_eq!(told["how"], "cant_tell", "{field}");
            let words = told["words"].as_str().unwrap();
            assert!(words.contains("whether it is gone"), "{field}: {words}");
        }
    }

    fn op(id: &str, status: &str) -> Op {
        Op {
            id: id.into(),
            safe: "base".into(),
            kind: "execute".into(),
            status: status.into(),
            tx_hash: None,
            updated_unix: 10,
        }
    }

    #[test]
    fn a_first_check_always_asks_for_a_full_look() {
        let now = snapshot(&portfolio("100.00", "protected", false), 1_000);
        let out = answer(None, &now, &[], false, &[], json!([]), &none());
        assert_eq!(out["changed"], false);
        assert_eq!(out["last_check"], Value::Null);
        assert_eq!(out["full_look_because"], json!(["no_earlier_check"]));
        assert_eq!(out["note"], NOTE);
    }

    #[test]
    fn nothing_changed_still_names_what_needs_a_look() {
        let p = portfolio("100.00", "no_stop", true);
        let prev = snapshot(&p, 1_000);
        let now = snapshot(&p, 2_000);
        let out = answer(
            Some(&prev),
            &now,
            &[],
            false,
            &[op("a", "pending")],
            json!([]),
            &none(),
        );
        assert_eq!(out["changed"], false);
        let why = out["full_look_because"].as_array().unwrap();
        for code in ["paused", "perp_without_full_stop", "unfinished_operation"] {
            assert!(why.contains(&json!(code)), "{code}");
        }
    }

    #[test]
    fn a_quiet_fleet_with_full_stops_needs_no_full_look() {
        let p = portfolio("100.00", "protected", false);
        let prev = snapshot(&p, 1_000);
        let now = snapshot(&p, 2_000);
        let out = answer(Some(&prev), &now, &[], false, &[], json!([]), &none());
        assert_eq!(out["changed"], false);
        assert_eq!(out["everything_read"], true);
        assert_eq!(out["full_look_because"], json!([]));
        assert_eq!(out["data_age_seconds"], 30);
    }

    #[test]
    fn value_perp_and_operation_changes_are_reported() {
        let prev = snapshot(&portfolio("100.00", "protected", false), 1_000);
        let now = snapshot(&portfolio("90.00", "partly_protected", false), 2_000);
        let out = answer(
            Some(&prev),
            &now,
            &[op("b", "executed")],
            false,
            &[],
            json!([]),
            &none(),
        );
        assert_eq!(out["changed"], true);
        assert_eq!(out["value"]["then"], "100.00");
        assert_eq!(out["value"]["now"], "90.00");
        assert_eq!(out["perp_changes"][0]["then"]["stop"], "protected");
        assert_eq!(out["perp_changes"][0]["now"]["stop"], "partly_protected");
        assert_eq!(out["operations_since_last_check"][0]["id"], "b");
    }

    #[test]
    fn an_unread_safe_or_unknown_stop_is_not_everything_read() {
        let mut p = portfolio("100.00", "cant_tell", false);
        p["safes"] = json!([{"safe": "base", "error": "late"}]);
        let now = snapshot(&p, 2_000);
        let out = answer(None, &now, &[], false, &[], json!([]), &none());
        assert_eq!(out["everything_read"], false);
        assert_eq!(out["unread_safes"], json!(["base"]));
        assert!(
            out["full_look_because"]
                .as_array()
                .unwrap()
                .contains(&json!("safe_unreadable"))
        );
    }

    /// A wallet that isn't set up is named with its reason and never as a failed read. Everything
    /// was read only when nothing was found in it. A position last seen there isn't said to be
    /// closed.
    #[test]
    fn a_left_out_wallet_is_named_and_a_gap_is_not_everything_read() {
        let mut before = portfolio("100.00", "protected", false);
        before["global"]["perp_stops"][0]["safe"] = json!("old");
        let prev = snapshot(&before, 1_000);
        for (holds, everything) in [
            ("nothing_found", true),
            ("something", false),
            ("unknown", false),
        ] {
            let mut p = portfolio("100.00", "protected", false);
            p["global"]["perp_stops"] = json!([]);
            p["global"]["perp_positions_read"] = json!([{"safe": "base", "perp_dex": ""}]);
            let wallet = json!({"safe": "old", "reason": "not_set_up", "holds": holds});
            p["global"]["left_out"] = json!([wallet]);
            let now = snapshot(&p, 2_000);
            let out = answer(Some(&prev), &now, &[], false, &[], json!([]), &none());
            assert_eq!(out["everything_read"], everything, "{holds}");
            assert_eq!(out["left_out_safes"], json!([wallet]));
            assert_eq!(out["unread_safes"], json!([]));
            assert_eq!(out["perp_changes"][0]["closed"]["how"], "cant_tell");
        }
    }

    #[test]
    fn no_portfolio_answer_is_nothing_read() {
        let now = snapshot(&Value::Null, 2_000);
        let out = answer(None, &now, &[], false, &[], Value::Null, &none());
        assert_eq!(out["everything_read"], false);
        assert_eq!(out["unread_safes"], json!(["*"]));
    }

    #[test]
    fn the_last_check_survives_a_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).is_none());
        let s = snapshot(&portfolio("100.00", "protected", false), 1_000);
        save(dir.path(), &s).unwrap();
        assert_eq!(load(dir.path()), Some(s));
    }
}
