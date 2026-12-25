//! What the portfolio and `health_check` say while a Safe's past
//! activity is stuck on a range every connection refused
//! ([`crate::indexer::sync_stuck`]).
//!
//! Balances and positions are read live at the head and do not need the
//! activity record; only the list of tokens learned from it (tokens added to
//! the Safe's price list, `FeedRouteRegistered`) and the activity history do.
//! So the portfolio stays live and marks those two as stale, with their age.
//! User-facing words carry no block number and no tool name; the agent's remedy
//! names the tool and, where Orbit knows one, a connection that serves the
//! missing history.

use crate::indexer::sync_stuck::StuckRange;

/// The parts of a portfolio that depend on the activity record.
pub const HISTORY_DEPENDENT: [&str; 2] = ["token_list", "activity"];

/// "about 3 hours", "about 2 days", "a few minutes".
pub fn ago(secs: i64) -> String {
    let secs = secs.max(0);
    let hours = secs / 3600;
    if hours >= 48 {
        format!("about {} days", hours / 24)
    } else if hours >= 2 {
        format!("about {hours} hours")
    } else if secs >= 3600 {
        "about an hour".into()
    } else {
        "a few minutes".into()
    }
}

fn when(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0)
        .map(|d| d.format("%-d %b %Y, %H:%M UTC").to_string())
        .unwrap_or_else(|| "an unknown time".into())
}

fn rfc3339(unix: i64) -> Option<String> {
    chrono::DateTime::from_timestamp(unix, 0)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

/// The time the activity record reaches: the last block read, else when the
/// range was first refused.
fn record_reaches(rec: &StuckRange) -> i64 {
    rec.read_up_to_unix.unwrap_or(rec.since_unix)
}

/// The words every [`portfolio_warning`] carries, so a saved one can be told
/// apart and said again from the record as it stands.
const RECORD_STOPS: &str = "Orbit's record of this Safe's past activity stops at";

/// The portfolio warning for a live read: plain words, no block
/// number, no tool name.
pub fn portfolio_warning(rec: &StuckRange, now: i64) -> String {
    portfolio_warning_for(rec, now, true)
}

/// The portfolio warning, saying "Balances and
/// positions are up to date" only when they are (`live`: read now, or within
/// the refresh window). A saved reading past it has its own "last updated"
/// sentence, which this must not contradict.
pub fn portfolio_warning_for(rec: &StuckRange, now: i64, live: bool) -> String {
    let at = record_reaches(rec);
    format!(
        "{}{RECORD_STOPS} {} ({} ago), because the network connection it uses is missing part \
         of that history. A token added to your Safe's price list since then may not show here \
         yet. A network connection that keeps older activity fixes this.",
        if live {
            "Balances and positions are up to date. "
        } else {
            ""
        },
        when(at),
        ago(now - at)
    )
}

/// `w` is a [`portfolio_warning`] (saved with a reading).
pub fn is_portfolio_warning(w: &str) -> bool {
    w.contains(RECORD_STOPS)
}

/// The portfolio's structured marker: what is live, what is stale and how old.
pub fn doc_marker(rec: &StuckRange, now: i64) -> serde_json::Value {
    let at = record_reaches(rec);
    serde_json::json!({
        "status": "stuck",
        "live": ["balances", "positions"],
        "stale": HISTORY_DEPENDENT,
        "read_up_to_block": rec.from.saturating_sub(1),
        "read_up_to": rec.read_up_to_unix.and_then(rfc3339),
        "age_seconds": now.saturating_sub(at),
        "stuck_since": rfc3339(rec.since_unix),
    })
}

/// `health_check`'s per-Safe detail beside
/// `past_activity: "catching_up"`: the record is readable and has not yet
/// reached the block its last sync aimed at. How far behind, in plain words.
/// Not blocking.
pub fn catch_up_health_detail(at: u64, head: u64) -> serde_json::Value {
    let behind = head.saturating_sub(at);
    serde_json::json!({
        "blocking": false,
        "blocks_behind": behind,
        "read_up_to_block": at,
        "target_block": head,
        "note": format!(
            "Orbit is still catching up on this Safe's past activity: about {} blocks to go. \
             This isn't blocking anything.",
            super::group_digits(behind)
        ),
    })
}

/// `health_check`'s per-Safe detail while the connection refuses the older blocks a wallet that is
/// new here is searched in for USDC transfers. Not blocking.
pub fn older_transfers_health_detail(chain: &str) -> serde_json::Value {
    let name = crate::kit_chain::display_name(chain);
    serde_json::json!({
        "blocking": false,
        "note": format!(
            "Orbit can't look for older USDC transfers on {name} with this connection. New ones \
             are found. A network connection that keeps older activity fixes this."
        ),
    })
}

/// `health_check`'s per-Safe detail beside `past_activity: "stuck"`.
pub fn health_detail(rec: &StuckRange, now: i64) -> serde_json::Value {
    serde_json::json!({
        "stuck_at_block": rec.from,
        "refused_range": [rec.from, rec.to],
        "stuck_since": rfc3339(rec.since_unix),
        "stuck_for_hours": now.saturating_sub(rec.since_unix) / 3600,
        "history_age_hours": rec.read_up_to_unix.map(|t| now.saturating_sub(t) / 3600),
        "reason": rec.reason,
        "connections_asked": rec.endpoints,
    })
}

/// `health_check`'s blocking entry for a stuck Safe: a consequence, the
/// agent's remedy (tool and, where Orbit knows one, a connection that serves
/// older activity), and a user note in plain words.
pub fn health_entry(
    safe: &str,
    chain: &str,
    rec: &StuckRange,
    configured: &[String],
    now: i64,
) -> serde_json::Value {
    let name = crate::kit_chain::display_name(chain);
    let at = record_reaches(rec);
    let norm = |u: &str| u.trim().trim_end_matches('/').to_ascii_lowercase();
    let hint = crate::kit_chain::history_rpc_hint(chain)
        .filter(|h| !configured.iter().any(|u| norm(u) == norm(h)));
    let which = match hint {
        Some(h) => format!(
            "{h} (the network's own connection, which served this stretch when Orbit last \
             checked) or a paid provider's address"
        ),
        None => "a paid provider's address (from a provider like Alchemy or Infura)".into(),
    };
    serde_json::json!({
        "what": "past_activity",
        "status": "blocking",
        "safe": safe,
        "chain": chain,
        "stuck_at_block": rec.from,
        "consequence": format!(
            "Orbit's record of {safe}'s past activity on {name} has been stuck at block {} for {} \
             (it reaches {}). Every configured connection ({}) refused blocks {} to {}: {}. \
             Balances and positions still update live; tokens added to the Safe's price list \
             since then, and the activity history, are out of date.",
            rec.from,
            ago(now - rec.since_unix),
            when(at),
            rec.endpoints,
            rec.from,
            rec.to,
            rec.reason,
        ),
        "remedy": format!(
            "Add a {name} connection that keeps older activity: record_rpc_profile with \
             chain={chain}, kind=private and url set to {which}. Orbit keeps the current \
             connection behind it and asks each connection for a range the other refuses, so \
             the record catches up on the next read. Your Safe and setup stay as they are."
        ),
        "owner_note": format!(
            "Orbit can't read part of your Safe's past activity on {name}: the network \
             connection it uses is missing a stretch of history, so its record stops at {}. \
             Balances still update. Ask your agent to add a network connection that keeps \
             older activity.",
            when(at)
        ),
    })
}
