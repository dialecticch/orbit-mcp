//! Answers cut to a readable size, on the MCP wire only (see [`super::compact_result`]).
//!
//! `get_history` with view "events" and `get_market_context` with detail=true can be far longer
//! than an agent can read. They come in pages: whole entries, in their usual order, with
//! `next_cursor` and the sentence `more` while there is more. The owner page and Orbit's own calls
//! read the full answers. Nothing is shortened inside an entry, and warnings are on every page.
use rmcp::ErrorData as McpError;
use serde_json::{Map, Value, json};

/// The entries of one page, in characters of JSON. One entry is always given, however long.
const PAGE_CHARS: usize = 30_000;

const START_AGAIN: &str =
    "This cursor doesn't fit this call. Ask again without `cursor` to start from the first page.";

/// How many entries of `rows` fit on one page.
fn fits(rows: &[Value], limit: usize) -> usize {
    let mut used = 0usize;
    let n = rows
        .iter()
        .take_while(|row| {
            used += row.to_string().chars().count() + 1;
            used <= limit
        })
        .count();
    n.max(1).min(rows.len())
}

/// What the cursor of `get_history`'s events belongs to.
pub(crate) fn events_scope(safe: &str) -> String {
    format!("history_events:{safe}")
}

/// The page of `tool`'s answer that `args` asks for; `None` when it isn't paged.
pub(crate) fn page(
    tool: &str,
    args: Option<&Map<String, Value>>,
    full: &Value,
) -> Result<Option<Value>, McpError> {
    match tool {
        "get_history" if full["view"] == "events" => Ok(events(full, PAGE_CHARS)),
        "get_market_context" => {
            let cursor = args.and_then(|a| a.get("cursor")).and_then(Value::as_str);
            positions(full, cursor, PAGE_CHARS)
        }
        _ => Ok(None),
    }
}

fn events(full: &Value, limit: usize) -> Option<Value> {
    let rows = full["events"].as_array()?;
    let shown = fits(rows, limit);
    if shown == rows.len() && full["truncated"] != true {
        return None;
    }
    if shown == 0 {
        // Past the last event a page can reach.
        let mut out = full.clone();
        out["more"] = json!(OLDER_EVENTS);
        return Some(out);
    }
    let cursor = crate::activity::Cursor::encode(
        full["from_unix"].as_i64()?,
        full["to_unix"].as_i64()?,
        rows[shown - 1]["id"].as_str()?,
        &events_scope(full["safe"].as_str()?),
    );
    let mut out = full.clone();
    let o = out.as_object_mut()?;
    o.insert("events".into(), json!(rows[..shown]));
    o.insert("count".into(), json!(shown));
    o.insert("truncated".into(), json!(true));
    o.insert("next_cursor".into(), json!(cursor));
    o.insert("more".into(), json!(MORE_EVENTS));
    Some(out)
}

pub(crate) const MORE_EVENTS: &str = "There are more events in this window. For the next, older ones, call get_history again with view=\"events\", the same safe and cursor=next_cursor.";

const OLDER_EVENTS: &str = "Older events of this window can't be reached page by page. Ask again without cursor and with an earlier `to`.";

/// The positions of every feed, counted through in order.
fn positions(full: &Value, cursor: Option<&str>, limit: usize) -> Result<Option<Value>, McpError> {
    let Some(feeds) = full["package_feeds"].as_array() else {
        return Ok(None);
    };
    let rows: Vec<Value> = feeds
        .iter()
        .flat_map(|f| f["positions"].as_array().into_iter().flatten().cloned())
        .collect();
    // The place in the list only means something for this Safe and this list.
    let list = list_of(full, feeds);
    let from = match cursor {
        None => 0,
        Some(c) => c
            .strip_prefix("positions:")
            .and_then(|c| c.split_once(':'))
            .filter(|(_, l)| *l == list)
            .and_then(|(n, _)| n.parse::<usize>().ok())
            .filter(|n| *n < rows.len())
            .ok_or_else(|| McpError::invalid_params(START_AGAIN, None))?,
    };
    let to = from + fits(&rows[from..], limit);
    if from == 0 && to == rows.len() {
        return Ok(None);
    }
    let mut out = full.clone();
    let mut at = 0usize;
    for feed in out["package_feeds"].as_array_mut().into_iter().flatten() {
        if let Some(list) = feed["positions"].as_array_mut() {
            let start = at;
            at += list.len();
            let mut i = start;
            list.retain(|_| {
                i += 1;
                (from..to).contains(&(i - 1))
            });
        }
    }
    out["positions_on_this_page"] = json!(format!("{} to {} of {}", from + 1, to, rows.len()));
    if to < rows.len() {
        out["next_cursor"] = json!(format!("positions:{to}:{list}"));
        out["more"] = json!(
            "There are more positions. For the next ones, call get_market_context again with the same safe, detail=true and cursor=next_cursor. A feed without positions here has them on another page."
        );
    }
    Ok(Some(out))
}

/// A short checksum of the Safe and its position ids in their order, not of any figure.
fn list_of(full: &Value, feeds: &[Value]) -> String {
    let ids: Vec<_> = feeds
        .iter()
        .map(|f| {
            let rows = f["positions"].as_array().into_iter().flatten();
            json!([
                f["package_id"],
                rows.map(|p| &p["position_id"]).collect::<Vec<_>>()
            ])
        })
        .collect();
    let hash = alloy::primitives::keccak256(json!([full["safe"], ids]).to_string());
    alloy::primitives::hex::encode(&hash[..8])
}

/// How many events of one Safe a later page reads. Older ones are reached with an earlier `to`.
pub(crate) const EVENTS_READ: usize = if cfg!(test) { 701 } else { 5_001 };

/// The entries after the one `cursor` names. The window is the first page's.
pub(crate) fn after<T>(
    mut rows: Vec<T>,
    id: &str,
    id_of: impl Fn(&T) -> String,
) -> Result<Vec<T>, McpError> {
    let at = rows
        .iter()
        .position(|r| id_of(r) == id)
        .ok_or_else(|| McpError::invalid_params(START_AGAIN, None))?;
    Ok(rows.split_off(at + 1))
}

/// The start and end of the window, and the last entry given, from `get_history`'s cursor.
pub(crate) fn events_cursor(
    raw: Option<&str>,
    safe: &str,
) -> Result<Option<crate::activity::Cursor>, McpError> {
    crate::activity::Cursor::parse(raw, &events_scope(safe))
        .map_err(|_| McpError::invalid_params(START_AGAIN, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history(n: usize) -> Value {
        let events: Vec<Value> = (0..n)
            .map(|i| json!({"id": format!("demo:0x{i}:0"), "payload": "x".repeat(100)}))
            .collect();
        json!({"view": "events", "safe": "demo", "from_unix": 1, "to_unix": 9, "count": n,
               "truncated": false, "next_cursor": null, "events": events})
    }

    /// Page after page gives every event once, in order, and only the last says there's no more.
    #[test]
    fn events_come_in_pages_that_together_are_all_of_them() {
        let full = history(25);
        let mut left = full.clone();
        let mut seen = Vec::new();
        for _ in 0..25 {
            let page = events(&left, 1_000);
            let shown = page.as_ref().unwrap_or(&left);
            assert!(shown["events"].to_string().len() < 1_100);
            assert_eq!(shown["count"], shown["events"].as_array().unwrap().len());
            seen.extend(shown["events"].as_array().unwrap().clone());
            let Some(page) = page else { break };
            assert_eq!(page["truncated"], true);
            assert!(page["more"].as_str().unwrap().contains("next_cursor"));
            let c = events_cursor(page["next_cursor"].as_str(), "demo")
                .unwrap()
                .unwrap();
            assert_eq!((c.since, c.at), (1, 9));
            assert!(events_cursor(page["next_cursor"].as_str(), "other").is_err());
            let rows = full["events"].as_array().unwrap().clone();
            let rest = after(rows, &c.id, |r| r["id"].as_str().unwrap().into()).unwrap();
            left["count"] = json!(rest.len());
            left["events"] = json!(rest);
        }
        assert_eq!(json!(seen), full["events"]);
        assert!(after(vec![1], "gone", |n| n.to_string()).is_err());
    }

    /// The tool's own limit was reached: the page is full-size, and there is still a next one. Past
    /// the last reachable event, the answer says how to go on.
    #[test]
    fn a_list_cut_by_the_tool_itself_has_a_next_page() {
        let mut full = history(3);
        full["truncated"] = json!(true);
        let page = events(&full, 10_000).unwrap();
        assert_eq!(page["count"], 3);
        assert!(
            events_cursor(page["next_cursor"].as_str(), "demo")
                .unwrap()
                .is_some()
        );
        full["events"] = json!([]);
        let last = events(&full, 10_000).unwrap();
        assert!(last["next_cursor"].is_null());
        assert!(last["more"].as_str().unwrap().contains("earlier `to`"));
    }

    /// An entry longer than a page is given alone; a short answer stays as it is.
    #[test]
    fn one_long_entry_is_given_and_a_short_answer_is_unchanged() {
        assert_eq!(events(&history(3), 10).unwrap()["count"], 1);
        assert!(events(&history(3), 10_000).is_none());
        assert!(
            page("get_history", None, &json!({"view": "values"}))
                .unwrap()
                .is_none()
        );
        assert!(
            page("get_portfolio", None, &history(500))
                .unwrap()
                .is_none()
        );
    }

    /// Positions are counted through across feeds; warnings and every feed's age are on each page.
    #[test]
    fn positions_come_in_pages_across_feeds() {
        let feed = |name: &str, n: usize| {
            let positions: Vec<Value> = (0..n)
                .map(|i| json!({"position_id": format!("{name}{i}"), "note": "x".repeat(80)}))
                .collect();
            json!({"package_id": name, "feed_age_seconds": 5, "positions": positions})
        };
        let full = json!({"safe": "demo", "warnings": ["stale"], "package_feeds": [feed("a", 7), feed("b", 6)]});
        let (mut cursor, mut seen) = (None::<String>, Vec::new());
        loop {
            let page = positions(&full, cursor.as_deref(), 500).unwrap().unwrap();
            assert_eq!(page["warnings"], full["warnings"]);
            let feeds = page["package_feeds"].as_array().unwrap();
            assert!(feeds.len() == 2 && feeds.iter().all(|f| f["feed_age_seconds"] == 5));
            for f in feeds {
                seen.extend(f["positions"].as_array().unwrap().clone());
            }
            match page["next_cursor"].as_str() {
                Some(c) => cursor = Some(c.to_owned()),
                None => break,
            }
        }
        let ids: Vec<_> = seen
            .iter()
            .map(|p| p["position_id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "a0", "a1", "a2", "a3", "a4", "a5", "a6", "b0", "b1", "b2", "b3", "b4", "b5"
            ]
        );
        let first = positions(&full, None, 500).unwrap().unwrap();
        let next = first["next_cursor"].as_str().unwrap();
        let list = next.rsplit_once(':').unwrap().1;
        for bad in [
            format!("positions:13:{list}"),
            format!("positions:x:{list}"),
            "positions:2".into(),
        ] {
            assert!(positions(&full, Some(&bad), 500).is_err(), "{bad}");
        }
        // Another figure is the same list. Another Safe, order or position isn't.
        let mut other = full.clone();
        other["package_feeds"][0]["positions"][0]["note"] = json!("y");
        assert!(positions(&other, Some(next), 500).is_ok());
        for change in ["safe", "order", "gone"] {
            let mut other = full.clone();
            let rows = other["package_feeds"][0]["positions"]
                .as_array_mut()
                .unwrap();
            match change {
                "order" => rows.swap(0, 1),
                "gone" => drop(rows.remove(0)),
                _ => other["safe"] = json!("other"),
            }
            assert!(positions(&other, Some(next), 500).is_err(), "{change}");
        }
        assert!(positions(&full, None, 100_000).unwrap().is_none());
    }
}
