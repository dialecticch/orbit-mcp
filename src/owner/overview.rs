//! What the overview says: everything that needs the owner, and whether protection is on. Built here
//! once, for Orbit's own page and for the paired page, so the two can't say different things.
//!
//! What couldn't be read is named in `not_read`; it is never left out as if there were nothing.

use serde_json::{Value, json};

use super::needs_sources::{Listed, Unread};
use super::needs_you::NeedItem;
use super::{needs_sources, onchain_pause, rules_read};
use crate::portal::snapshot::{NotRead, OverviewPart};

/// One wallet's setup status, as `get_onboarding_status` answered; `None` when it couldn't be read.
#[derive(Clone, Debug)]
pub(crate) struct WalletRead {
    pub safe: String,
    pub address: String,
    pub chain: String,
    pub status: Option<Value>,
    /// Connected, and Orbit can't confirm it is the user's (`connected_safe`): nothing is asked for it.
    pub not_confirmed: bool,
}

/// Each wallet's reads for one overview.
#[derive(Clone, Debug, Default)]
pub(crate) struct WalletReads {
    /// `protection_status::entry` per wallet that has one.
    pub protection: Vec<Value>,
    /// `{safe, address, chain, readiness, never_set_up}` per wallet.
    pub readiness: Vec<Value>,
    pub wallets: Vec<WalletRead>,
    /// No wallet is set up on this installation at all.
    pub none_set_up: bool,
}

impl WalletReads {
    /// Only the wallets `keep` names.
    pub(crate) fn only(mut self, keep: impl Fn(&str) -> bool) -> Self {
        let named = |v: &Value| v["safe"].as_str().is_some_and(&keep);
        self.protection.retain(named);
        self.readiness.retain(named);
        self.wallets.retain(|w| keep(&w.safe));
        self
    }
}

/// The paying wallet's plan: its `get_billing_status` answer, `None` when it couldn't be read.
#[derive(Clone, Debug)]
pub(crate) struct PlanRead {
    pub safe: String,
    pub address: String,
    pub chain: String,
    pub status: Option<Value>,
}

#[derive(Clone, Debug)]
pub(crate) struct Overview {
    /// `None`: the list couldn't be read. What the wallets need is then not told apart from it.
    pub needs: Option<Vec<NeedItem>>,
    pub not_read: Vec<Unread>,
    /// `on`, `off`, `unread`, or `None` when there is nothing to say yet.
    pub protection: Option<&'static str>,
}

impl Overview {
    /// The part of the answer beside the list itself, the same for both pages. `terms`:
    /// [`crate::terms::overview_state`].
    pub(crate) fn part(&self, terms: Option<&'static str>) -> OverviewPart {
        OverviewPart {
            needs_read: self.needs.is_some(),
            protection: self.protection,
            terms,
            not_read: self
                .not_read
                .iter()
                .map(|u| NotRead {
                    // 0: a network Orbit has no number for; still said, never left out.
                    chain: crate::chain::chain_id_for(&u.chain).unwrap_or_default(),
                    safe: u.address.clone(),
                    wallet: u.safe.clone(),
                    account: None,
                    what: u.what,
                })
                .collect(),
        }
    }
}

/// `list`: the store's list ([`super::portal_routes::needs`]), `None` when it couldn't be read.
pub(crate) fn overview(
    list: Option<Listed>,
    reads: &WalletReads,
    plan: Option<&PlanRead>,
    now: i64,
) -> Overview {
    let mut own: Vec<NeedItem> = Vec::new();
    if reads.none_set_up {
        own.push(first_setup(now));
    }
    let mut not_read = Vec::new();
    for w in &reads.wallets {
        let read = w.status.as_ref().is_some_and(|s| !setup_unread(s));
        if !read {
            not_read.push(Unread {
                safe: w.safe.clone(),
                address: w.address.clone(),
                chain: w.chain.clone(),
                what: "setup",
            });
        }
        if let Some(s) = w.status.as_ref().filter(|_| !w.not_confirmed) {
            own.extend(wallet_need(w, s, now));
        }
    }
    let needs = list.map(|list| {
        let Listed { mut items, unread } = list;
        not_read.extend(unread);
        let asked: Vec<_> = reads
            .readiness
            .iter()
            .filter(|r| {
                let same = |w: &WalletRead| r["safe"] == w.safe.as_str();
                !reads.wallets.iter().any(|w| w.not_confirmed && same(w))
            })
            .cloned()
            .collect();
        items.extend(needs_sources::readiness(&asked, now).filter(|line| !covered(line, &own)));
        super::needs_you::order(&mut items);
        let renewal_listed = items.iter().any(|i| i.id.starts_with("renewal:"));
        if !renewal_listed {
            items.extend(plan.and_then(|p| plan_due(p, now)));
        }
        // One backup covers every wallet of this installation: it is asked for once.
        let mut backup_listed = false;
        own.retain(|i| {
            !i.id.starts_with("backup:") || !std::mem::replace(&mut backup_listed, true)
        });
        items.extend(own);
        items
    });
    if let Some(p) = plan.filter(|p| p.status.is_none()) {
        not_read.push(Unread {
            safe: p.safe.clone(),
            address: p.address.clone(),
            chain: p.chain.clone(),
            what: "plan",
        });
    }
    Overview {
        needs,
        not_read,
        protection: protection(reads).map(|p| match p {
            // The setup status can be the first to say protection is off: "on" never stands beside it.
            "on" if reads.wallets.iter().any(status_says_off) => "off",
            p => p,
        }),
    }
}

fn status_says_off(w: &WalletRead) -> bool {
    w.status.as_ref().is_some_and(|s| {
        let p = &s["protection"];
        !p.is_null() && p["ready"] != true && p["status"] != "unknown"
    })
}

/// One wallet's protection: off whenever it was last seen off, also by an old reading; an "on" kept
/// after a failed check isn't known to be on. `None`: turning on, neither on nor off yet.
fn wallet_protection(e: &Value) -> Option<&'static str> {
    let state = e["state"].as_str().unwrap_or("unknown");
    // Stopped, stuck or turned off. Without a reason it runs, and only waits for new settings.
    let restart_needed = !e["reason"].is_null() || e["turned_off"] == true;
    if state == "off" || state == "needs_restart" && restart_needed {
        return Some("off");
    }
    if state == "unknown" || e["read"]["status"] == "unread" || e["read"]["status"] == "stale" {
        return Some("unread");
    }
    matches!(state, "on" | "needs_restart").then_some("on")
}

/// Protection across the wallets: one without it is never hidden by one that couldn't be read, and
/// it is on only when each one is. `None` only while one is turning on and nothing worse is known,
/// or without any wallet: a wallet with no protection reading at all is unread.
fn protection(reads: &WalletReads) -> Option<&'static str> {
    let entries = &reads.protection;
    let missing = |w: &&WalletRead| !entries.iter().any(|e| e["safe"] == w.safe.as_str());
    let each: Vec<_> = entries
        .iter()
        .map(wallet_protection)
        .chain(reads.wallets.iter().filter(missing).map(|_| Some("unread")))
        .collect();
    [Some("off"), Some("unread"), None, Some("on")]
        .into_iter()
        .find(|p| each.contains(p))
        .flatten()
}

#[derive(Clone, Copy, PartialEq)]
enum Setup {
    Done,
    Open,
    Unread,
}

/// The first setup, by Orbit's own verdict: `null` is its record saying "not done" while the read
/// that could prove otherwise failed, so the setup is still open.
fn setup(status: &Value) -> Setup {
    let p = &status["batch_prerequisites"];
    match p.get("first_setup_complete") {
        Some(Value::Bool(true)) => return Setup::Done,
        Some(Value::Bool(false) | Value::Null) => return Setup::Open,
        _ => {}
    }
    let done = p["execution_confirmed"] == true
        && (p["local_root_active"] == true || p["configuration_only"] == true)
        || p["root_update"]["state"] == "executed";
    match p.get("execution_confirmed") {
        Some(Value::Null) => Setup::Unread,
        _ if done => Setup::Done,
        _ => Setup::Open,
    }
}

fn setup_unread(status: &Value) -> bool {
    status["batch_prerequisites"].get("first_setup_complete") == Some(&Value::Null)
        || setup(status) == Setup::Unread
}

/// Protection that is ready, or couldn't be checked just now, doesn't undo a finished setup. While
/// an update is under way the status carries no protection at all.
fn protection_holds(status: &Value, chain: &str) -> bool {
    let p = &status["protection"];
    if p.is_null() {
        let update = &status["batch_prerequisites"]["root_update"]["state"];
        return update == "waiting" || update == "executed";
    }
    (p["ready"] == true || p["status"] == "unknown") && p["chain"] == chain
}

/// Nothing is set up yet: the one item that belongs to no wallet.
fn first_setup(now: i64) -> NeedItem {
    let nowhere = WalletRead {
        safe: String::new(),
        address: String::new(),
        chain: String::new(),
        status: None,
        not_confirmed: false,
    };
    NeedItem {
        network: None,
        open_safe: None,
        technical: Value::Null,
        ..notice(
            "setup".into(),
            "Finish setting up your agent".into(),
            Some("A few steps, then your agent can start."),
            &nowhere,
            "wallets",
            now,
        )
    }
}

fn notice(
    id: String,
    title: String,
    detail: Option<&str>,
    w: &WalletRead,
    open: &'static str,
    now: i64,
) -> NeedItem {
    NeedItem {
        title_at: None,
        sign_return: None,
        id,
        kind: "notice",
        title,
        detail: detail.map(str::to_owned),
        network: Some(crate::kit_chain::canonicalize(&w.chain)),
        since: now,
        review: None,
        proposal_id: None,
        reset_safe: None,
        batch: None,
        open: Some(open),
        open_safe: Some(w.safe.clone()),
        technical: json!({ "safe": w.safe }),
    }
}

/// The one thing this wallet's own setup status asks of the owner, if any.
fn wallet_need(w: &WalletRead, status: &Value, now: i64) -> Option<NeedItem> {
    let p = &status["batch_prerequisites"];
    let network = onchain_pause::network_name(&w.chain);
    let own = status["safe"] == w.safe.as_str() && p["machine"] == w.safe.as_str();
    let update = &p["root_update"];
    if own && update["state"] == "waiting" && !update["tx_builder_json"].is_null() {
        return Some(notice(
            format!("root:{}", w.safe),
            format!("Approve a permissions update on {network}"),
            Some("Your agent prepared it. Nothing changes until you approve it."),
            w,
            "changes",
            now,
        ));
    }
    let guard = &status["protection"];
    if !guard.is_null() && guard["ready"] != true && guard["chain"] == w.chain.as_str() {
        let said = match guard["status"].as_str() {
            Some("needs_funding") => Some((
                format!("Protection on {network} needs network fees"),
                Some(
                    "Its key can’t pay for an emergency pause right now. Your agent can top it up.",
                ),
            )),
            // It runs but completes no check of this wallet; Orbit's own reason says so.
            Some("watchdog_stuck") => Some((
                format!("Protection on {network} needs a restart"),
                guard["reason"].as_str(),
            )),
            Some("needs_watchdog") if guard["turned_off"] == true => Some((
                format!("Protection is turned off on {network}"),
                guard["reason"].as_str(),
            )),
            // A check that hasn't reported yet is not a stopped one: no item for it.
            Some("needs_watchdog") => Some((
                format!("Protection isn’t running on {network}"),
                Some("The check that watches your wallet isn’t running on this computer."),
            )),
            _ => None,
        };
        if let Some((title, detail)) = said {
            let id = format!("protection:{}", w.safe);
            return Some(notice(id, title, detail, w, "protection", now));
        }
    }
    let backup = &status["recovery_backup"];
    let backup_open = backup["required"] == true && backup["saved_by_user"] != true;
    let read = setup(status);
    let holds = protection_holds(status, &w.chain);
    let same = own
        && p["chain"] == w.chain.as_str()
        && p["safe_address"]
            .as_str()
            .is_some_and(|a| a.eq_ignore_ascii_case(&w.address));
    if same && read != Setup::Open && holds && !backup_open {
        return None;
    }
    if own && read == Setup::Done && holds && backup_open {
        return Some(notice(
            format!("backup:{}", w.safe),
            "Save your backup".into(),
            Some("It’s the only way to recover your agent’s wallet and the funds on it."),
            w,
            "recovery",
            now,
        ));
    }
    Some(notice(
        format!("setup:{}", w.safe),
        format!("Finish setting up {network}"),
        None,
        w,
        "wallets",
        now,
    ))
}

/// Whether the one readiness line names the same fact as a wallet's own item: a backup is per agent
/// wallet, protection per network.
fn covered(line: &NeedItem, own: &[NeedItem]) -> bool {
    let Some(entry) = line
        .technical
        .as_array()
        .into_iter()
        .flatten()
        .find(|e| e["words"].as_str() == Some(line.title.as_str()))
    else {
        return false;
    };
    let (prefix, per_network) = match entry["key"].as_str() {
        Some("backup_unsaved") => ("backup:", false),
        Some("protection_off" | "protection_needs_restart") => ("protection:", true),
        _ => return false,
    };
    let Some(safe) = &line.open_safe else {
        return false;
    };
    let network = entry["chain"].as_str().map(crate::kit_chain::canonicalize);
    own.iter().any(|i| {
        i.id == format!("{prefix}{safe}")
            && (!per_network || network.is_some() && i.network == network)
    })
}

/// A paid plan whose payment is due and which is still on. The date is the end of the period paid for.
fn plan_due(p: &PlanRead, now: i64) -> Option<NeedItem> {
    let plan = rules_read::current_plan(p.status.as_ref()?);
    if plan["state"] != "due" {
        return None;
    }
    let tier = match plan["tier"].as_str()? {
        t @ ("basic" | "pro") => rules_read::tier_words(t),
        _ => return None,
    };
    let due = plan["next_payment_due"]
        .as_str()
        .and_then(|d| chrono::DateTime::parse_from_rfc3339(d).ok())
        .map(|d| {
            let d = d.with_timezone(&chrono::Utc);
            format!("Payment was due on {}.", d.format("%-d %B %Y"))
        });
    let w = WalletRead {
        safe: p.safe.clone(),
        address: p.address.clone(),
        chain: p.chain.clone(),
        status: None,
        not_confirmed: false,
    };
    let title = format!("Your {tier} plan needs renewing");
    Some(notice(
        "plan-due".into(),
        title,
        due.as_deref(),
        &w,
        "billing",
        now,
    ))
}

#[cfg(test)]
#[path = "overview_tests.rs"]
mod tests;
