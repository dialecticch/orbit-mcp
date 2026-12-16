//! Readiness items in plain words: one list per wallet of what still stands between it and working,
//! for `get_onboarding_status` (`readiness`), the owner page's Needs you and the agent state.
//!
//! Every item comes from a verdict Orbit already gives elsewhere; nothing is worked out again here.
//! Protection items come from the protection status ([`super::protection_status::entry`]). The
//! `words` are the sentence already behind each verdict, or `null` when there is none.
//!
//! A read that fails never reads as "not ready": `ready` is `false` only for an item from a fresh
//! read, `null` when a part couldn't be read (and `read` then isn't fresh), `true` when nothing is open.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::protection_status::read_field;

pub const KEYS: [&str; 9] = [
    "setup_unfinished",
    "markets_not_chosen",
    "protection_off",
    "protection_needs_restart",
    "protection_unknown",
    "backup_unsaved",
    "permissions_update_waiting",
    "plan_unpaid",
    "connections_unapproved",
];
/// `connection_unread` is the tenth key: the network didn't answer this status's check.
pub const CONNECTION_UNREAD: &str = "connection_unread";
pub const ACTIONS: [&str; 8] = [
    "turn_on",
    "add_fees",
    "restart",
    "check_again",
    "open_setup",
    "pay_plan",
    "choose_markets",
    "open_connections",
];

/// What the status itself doesn't carry, read by the caller.
#[derive(Debug, Default, Clone)]
pub struct Facts {
    /// The protection status entry for this wallet (1.2), with its last good answer applied;
    /// `None` when the status carries no protection verdict (setup not finished).
    pub protection: Option<Value>,
    /// Orbit refuses this wallet's rooted actions: it has no instruction root (`unrooted_reason`).
    pub unrooted: bool,
    /// The renewal check's notice for this wallet, when a due renewal waits for the owner.
    pub plan_notice: Option<String>,
    /// This wallet's network connections wait for the owner's wallet.
    pub connections_waiting: bool,
}

fn item(
    key: &str,
    chain: &Value,
    words: Option<&str>,
    action: Option<&str>,
    blocks_trading: bool,
) -> Value {
    json!({
        "key": key,
        "chain": chain,
        "words": words,
        "action": action,
        "blocks_trading": blocks_trading,
    })
}

/// One wallet's readiness from its `get_onboarding_status` body and the [`Facts`] beside it.
pub fn build(status: &Value, facts: &Facts, now: i64) -> Value {
    let p = &status["batch_prerequisites"];
    let chain = if p["chain"].is_string() {
        p["chain"].clone()
    } else {
        facts
            .protection
            .as_ref()
            .map(|e| e["chain"].clone())
            .unwrap_or(Value::Null)
    };
    let mut items = Vec::new();
    // An item from a fresh read: the wallet is certainly not ready.
    let mut settled_open = false;
    // The first part that couldn't be read (its read field).
    let mut unread: Option<Value> = None;
    let summary = status["summary"].as_str();

    // Setup. `first_setup_complete: null` is Orbit's own "not done" while the chain read that could
    // prove otherwise failed: the item stays, but it doesn't make the wallet "not ready".
    let setup_open = match p.get("first_setup_complete") {
        Some(Value::Bool(true)) => false,
        Some(Value::Bool(false)) => {
            settled_open = true;
            true
        }
        _ if !p.is_object() => {
            // No setup facts at all: a Safe that is still a placeholder, or a status Orbit couldn't
            // tie to this wallet. Only the first is known to be open.
            if status["safe"].is_string() && facts.unrooted {
                settled_open = true;
                true
            } else {
                unread.get_or_insert_with(|| read_field("unread", None, None));
                false
            }
        }
        _ => {
            let reason = facts
                .protection
                .as_ref()
                .and_then(|e| e["read"]["reason"].as_str().or(e["reason"].as_str()));
            unread.get_or_insert_with(|| read_field("unread", None, reason));
            true
        }
    };
    if setup_open {
        items.push(item(
            "setup_unfinished",
            &chain,
            summary,
            Some("open_setup"),
            facts.unrooted,
        ));
        // The perps package's market list, asked during the first setup.
        if p["perp_market_list"] == "needed" {
            items.push(item(
                "markets_not_chosen",
                &chain,
                None,
                Some("choose_markets"),
                false,
            ));
        }
    }

    // Protection, as the protection status says it; catching up and on are no item.
    if let Some(e) = &facts.protection {
        let key = match e["state"].as_str() {
            Some("off") => Some("protection_off"),
            Some("needs_restart") => Some("protection_needs_restart"),
            Some("unknown") => Some("protection_unknown"),
            _ => None,
        };
        let fresh = e["read"]["status"] == "fresh";
        if !fresh {
            unread.get_or_insert_with(|| e["read"].clone());
        }
        if let Some(key) = key {
            settled_open |= fresh;
            items.push(item(
                key,
                &e["chain"],
                e["reason"].as_str(),
                e["action"].as_str(),
                false,
            ));
        }
    }

    // After the first setup: the recovery backup, and a permission update waiting for the owner.
    if p["first_setup_complete"] == true {
        let backup = &status["recovery_backup"];
        if backup["required"] == true && backup["saved_by_user"] == false {
            settled_open = true;
            items.push(item(
                "backup_unsaved",
                &chain,
                backup["tell_the_user"].as_str(),
                None,
                false,
            ));
        }
        let update = &p["root_update"];
        if update["state"] == "waiting" && !update["tx_builder_json"].is_null() {
            settled_open = true;
            items.push(item(
                "permissions_update_waiting",
                &chain,
                None,
                None,
                false,
            ));
        }
    }

    if let Some(notice) = &facts.plan_notice {
        settled_open = true;
        items.push(item(
            "plan_unpaid",
            &chain,
            Some(notice),
            Some("pay_plan"),
            false,
        ));
    }
    if facts.connections_waiting {
        settled_open = true;
        items.push(item(
            "connections_unapproved",
            &chain,
            Some(super::needs_sources::CONNECTIONS_WAITING),
            Some("open_connections"),
            false,
        ));
    }
    // The network didn't answer this status's check: a read that failed, never "not ready".
    if status["rpc_reachable"]["reachable"] == false {
        unread.get_or_insert_with(|| read_field("unread", None, None));
        items.push(item(
            CONNECTION_UNREAD,
            &status["rpc_reachable"]["chain"],
            None,
            Some("open_connections"),
            false,
        ));
    }

    let (ready, read) = match (settled_open, unread) {
        (true, None) => (json!(false), read_field("fresh", Some(now), None)),
        (true, Some(read)) => (json!(false), read),
        (false, Some(read)) => (Value::Null, read),
        (false, None) => (json!(true), read_field("fresh", Some(now), None)),
    };
    json!({ "ready": ready, "items": items, "read": read })
}

/// A wallet whose status couldn't be read: `ready: null`, the last good items as `stale`, or none.
pub fn not_read(saved: Option<&Value>) -> Value {
    match saved {
        Some(s) => json!({
            "ready": Value::Null,
            "items": s["items"],
            "read": read_field("stale", s["read"]["observed_at"].as_i64(), None),
        }),
        None => json!({
            "ready": Value::Null,
            "items": [],
            "read": read_field("unread", None, None),
        }),
    }
}

/// The renewal check's notice for one wallet, as Needs you reads it: a saved "renewal isn't
/// turned on" decision is dropped once that wallet's signed renewal is on.
pub fn plan_notice(state_dir: &Path, machine: &str, renewal_on: bool) -> Option<String> {
    let watch = crate::tools::renewal_watch::load(state_dir);
    let d = watch.safes.get(machine)?;
    if d.status == "no_consent" && renewal_on {
        return None;
    }
    d.owner_notice.clone()
}

/// Whether a wallet's signed renewal is on (the agent rules' `auto_renew` names it).
pub fn renewal_on(mandates: &crate::policy::registry::MandateRegistry, machine: &str) -> bool {
    mandates
        .active_global()
        .filter(|g| crate::policy::g1_runtime::names_safe(g, machine))
        .and_then(|g| g.global.auto_renew)
        .is_some()
}

fn saved_path(state_dir: &Path) -> PathBuf {
    state_dir.join("owner").join("readiness-last.json")
}

/// The last fresh readiness per wallet. Anything unreadable is no saved entry.
pub fn load_saved(state_dir: &Path) -> BTreeMap<String, Value> {
    std::fs::read(saved_path(state_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Saves the fresh readiness per wallet, whole-file replace in the same folder.
pub fn save(state_dir: &Path, wallets: &[(String, Value)]) -> std::io::Result<()> {
    let mut saved = load_saved(state_dir);
    for (machine, r) in wallets {
        if r["read"]["status"] == "fresh" {
            saved.insert(machine.clone(), r.clone());
        }
    }
    let path = saved_path(state_dir);
    let dir = path.parent().unwrap_or(state_dir);
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut tmp, &serde_json::to_vec(&saved)?)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path).map_err(|e| e.error)?;
    Ok(())
}

/// How long a saved readiness counts as fresh for the agent state: the owner page's wallet-check
/// window.
pub const SAVED_FRESH_S: i64 = super::needs_sources::WALLET_CHECK_TTL_S;

/// `readiness` beside the agent state, from the saved readiness of the configured wallets only (no
/// network read): `false` if any wallet isn't ready, `null` if any is unknown or none is saved.
pub fn overall(saved: &BTreeMap<String, Value>, machines: &[String], now: i64) -> Value {
    let mut ready = Some(true);
    let mut oldest: Option<i64> = None;
    for m in machines {
        let Some(r) = saved.get(m) else {
            if ready != Some(false) {
                ready = None;
            }
            continue;
        };
        match r["ready"].as_bool() {
            Some(false) => ready = Some(false),
            Some(true) => {}
            None if ready != Some(false) => ready = None,
            None => {}
        }
        if let Some(at) = r["read"]["observed_at"].as_i64() {
            oldest = Some(oldest.map_or(at, |o| o.min(at)));
        }
    }
    if machines.is_empty() {
        ready = None;
    }
    let read = match oldest {
        None => read_field("unread", None, None),
        Some(at) if ready.is_some() && now - at <= SAVED_FRESH_S => {
            read_field("fresh", Some(at), None)
        }
        Some(at) => read_field("stale", Some(at), None),
    };
    json!({ "ready": ready, "read": read })
}

#[cfg(test)]
#[path = "readiness_tests.rs"]
mod tests;
