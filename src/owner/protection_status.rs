//! One protection status per wallet and network, for every page.
//!
//! The Overview, Settings and the Needs you items used to work protection out three ways and could
//! disagree. This read gives one answer per Safe, from the verdict `get_onboarding_status` already
//! returns (`protection`), so it can't say something the setup status doesn't. It only names the
//! state and the one thing the page offers; the page never decides either itself.
//!
//! A read that fails never becomes "off" or "on": the last good answer is returned as `stale`
//! (kept on disk, so it survives a restart), or the state is `unknown` when there is none.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

pub const ROUTE: &str = "/api/owner/protection";

/// The page's states. `on` is said only for a healthy verdict whose protection wallet can pay for a
/// pause: a running watchdog that couldn't pay for one isn't protecting anything.
pub const STATES: [&str; 5] = ["on", "catching_up", "off", "needs_restart", "unknown"];
pub const ACTIONS: [&str; 4] = ["turn_on", "add_fees", "restart", "check_again"];

/// How a read went (the shared read field, ORBIT-SHAPES 1.1).
pub fn read_field(status: &str, observed_at: Option<i64>, reason: Option<&str>) -> Value {
    json!({ "status": status, "observed_at": observed_at, "reason": reason })
}

fn u(v: &Value) -> Option<alloy::primitives::U256> {
    // An empty or non-numeric string is "unread", never zero.
    v.as_str()
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse().ok())
}

/// What the protection wallet still needs to reach its full reserve, or `None` when nothing is
/// needed or Orbit couldn't read it. Never a zero amount.
pub fn needs_fees(guardian: &Value, symbol: Option<&str>) -> Option<Value> {
    let balance = u(&guardian["balance_base_units"])?;
    let floor = u(&guardian["floor_base_units"])?;
    if balance >= floor {
        return None;
    }
    let short = floor - balance;
    Some(json!({
        "amount": crate::settings_consent::native_amount(&short.to_string()),
        "symbol": symbol,
        "base_units": short.to_string(),
    }))
}

/// One network's entry from the `protection` verdict of `get_onboarding_status`.
/// `restart_pending`: the saved watchdog settings wait for a restart (install-wide).
pub fn entry(machine: &str, p: &Value, restart_pending: bool, now: i64) -> Value {
    let status = p["status"].as_str().unwrap_or("unknown");
    let reason = p["reason"].as_str();
    let stopped = reason == Some(crate::tools::WATCHDOG_STOPPED) || p["turned_off"] == true;
    let fees = needs_fees(&p["guardian"], p["native_unit"].as_str());
    let (state, action, reason) = match status {
        "healthy" if restart_pending => ("needs_restart", Some("restart"), None),
        // Healthy and able to pay for a pause; below its full reserve the page offers a top-up.
        "healthy" => ("on", fees.as_ref().map(|_| "add_fees"), None),
        "watchdog_unverified" => ("catching_up", None, reason),
        "needs_funding" => ("off", Some("turn_on"), reason),
        "needs_watchdog" if stopped => ("needs_restart", Some("restart"), reason),
        "watchdog_stuck" => ("needs_restart", Some("restart"), reason),
        "needs_watchdog" => ("off", Some("turn_on"), reason),
        // Nothing the page can do here; the reason says why.
        "unsupported_host" => ("off", None, reason),
        _ => ("unknown", Some("check_again"), reason),
    };
    let read = if state == "unknown" {
        read_field("unread", None, reason)
    } else {
        read_field("fresh", Some(now), None)
    };
    json!({
        "safe": machine,
        "address": p["safe_address"],
        "chain": p["chain"],
        "state": state,
        "action": action,
        "reason": reason,
        "turned_off": p["turned_off"] == true,
        // A wallet short of fees shows the amount whatever the state; never "0".
        "needs_fees": if state == "unknown" { None } else { fees },
        "read": read,
    })
}

/// How old a saved reading may be and still stand in for a failed read.
pub const LAST_GOOD_MAX_AGE_SECS: i64 = 24 * 60 * 60;

/// A fresh entry replaces the saved one; an `unknown` entry falls back to the saved one, marked
/// `stale` with this read's reason, so a failed read never reads as a change of state.
pub fn with_last_good(fresh: Value, saved: Option<&Value>, now: i64) -> Value {
    if fresh["state"] != "unknown" {
        return fresh;
    }
    // A saved reading from the future (clock change) or older than a day is no saved reading.
    let usable = |s: &&Value| {
        s["state"] != "unknown"
            && s["read"]["observed_at"]
                .as_i64()
                .is_some_and(|t| t <= now && now - t <= LAST_GOOD_MAX_AGE_SECS)
    };
    // Only a reading of this same Safe on this same network: the name may now point elsewhere.
    let same_safe = |s: &&Value| s["address"] == fresh["address"] && s["chain"] == fresh["chain"];
    let Some(saved) = saved.filter(usable).filter(same_safe) else {
        return fresh;
    };
    let mut out = saved.clone();
    out["read"] = read_field(
        "stale",
        saved["read"]["observed_at"].as_i64(),
        fresh["reason"]
            .as_str()
            .or(fresh["read"]["reason"].as_str()),
    );
    out["action"] = json!("check_again");
    out
}

fn saved_path(state_dir: &Path) -> PathBuf {
    state_dir.join("owner").join("protection-last.json")
}

/// The last good entry per Safe. Anything unreadable is treated as no saved entry (the answer is
/// then `unknown`, never a guess).
pub fn load_saved(state_dir: &Path) -> BTreeMap<String, Value> {
    std::fs::read(saved_path(state_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Saves the good entries, whole-file replace in the same folder.
pub fn save(state_dir: &Path, entries: &[Value]) -> std::io::Result<()> {
    let mut saved = load_saved(state_dir);
    for e in entries {
        if e["read"]["status"] == "fresh"
            && let Some(machine) = e["safe"].as_str()
        {
            saved.insert(machine.to_owned(), e.clone());
        }
    }
    let path = saved_path(state_dir);
    let dir = path.parent().unwrap_or(state_dir);
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut tmp, &serde_json::to_vec(&saved)?)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path).map_err(|e| e.error)?;
    std::fs::File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
#[path = "protection_status_tests.rs"]
mod tests;
