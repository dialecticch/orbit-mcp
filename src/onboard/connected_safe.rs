//! Whether a Safe connected with `configure_safe` is known to be the user's own.
//!
//! Connecting a Safe takes only its address, so a mistyped or copied address could be a wallet
//! somebody else controls, and money sent to it would be lost. When Orbit can't tell from its own
//! records that one of the Safe's approval keys is the user's, connecting saves a mark. While the
//! mark counts, Orbit shows no address to copy and asks for no money for that wallet.
//!
//! What counts as knowing the user's key ([`known_keys`]):
//! - the wallets a finished setup handed its Safe to (the ownership receipt), and
//! - a record of approval keys that one of them signed ([`PinSource::OwnerPage`]).
//!
//! A record taken from the reference connections alone ([`PinSource::Reference`]) says who controls
//! a Safe, not that the user does, so it never counts. Neither does a key Orbit itself holds.
//!
//! The keys in an ownership receipt come from the setup answers, which the agent records. They are
//! confirmed by the hand-over on the network, not by a signature. A wrong key there has already
//! been handed the new wallet, so counting it adds little; this check is for a mistyped or copied
//! address. Setup answers without a finished hand-over never count.
//!
//! Known limit: one of the user's keys among the Safe's keys is enough, whatever the others are.
//!
//! Only `configure_safe` writes a mark: a Safe Orbit created, a restored state folder and a Safe
//! that was already configured never get one.

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::owner_pin::{self, PinSource};
use crate::settings::{MachineConfig, Settings};

/// What the user is told about a marked wallet.
pub const NOT_CONFIRMED: &str = "Orbit can't confirm that this wallet is yours, so don't send \
     money to it. Setup creates a new wallet that you control.";

/// What the agent does about a marked wallet.
pub const NOT_CONFIRMED_NEXT: &str = "Tell the user: Orbit can't confirm that this wallet is \
     theirs, so they shouldn't send money to it. Don't give its address as a place to send money, \
     and don't ask them to fund it. If they want to use Orbit, offer Quick Setup, which creates a \
     new wallet they control.";

/// The way out, for the agent. Only the user knows whether the wallet is theirs.
pub const OUT_FIRST: &str = "Ask the user whether the wallet is theirs. If it isn't, offer to take \
     it out of Orbit on this device before they pay for a new one: configure_safe with this wallet \
     and disconnect=true. The wallet itself stays as it is.";

/// The network couldn't be read, so nothing was saved.
pub const UNREADABLE: &str = "Orbit couldn't read this wallet on the network just now, so it \
     didn't connect it and nothing was saved. Try again in a few minutes. A wallet created in the \
     last half hour may also need a little longer.";

/// A Safe's mark, as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mark {
    pub chain_id: u64,
    pub safe: Address,
    /// The approval keys read when it was connected.
    pub owners: Vec<Address>,
    pub connected_at: i64,
}

/// What connecting a Safe with these approval keys means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ownership {
    /// Known to be the user's: connect it as before.
    Known,
    /// Orbit knows no approval key of the user: connect it with a mark.
    NotConfirmed,
    /// Orbit knows the user's approval keys (these), and none of them controls this Safe.
    SomeoneElses(Vec<Address>),
}

fn path(state_dir: &Path, chain_id: u64, safe: Address) -> PathBuf {
    state_dir
        .join("connected-safes")
        .join(format!("{chain_id}-{safe:x}.json"))
}

/// The approval keys Orbit knows to be the user's, and whether `safe` itself is one Orbit has such
/// a record for (its keys may have changed since; that is the owner record's own check). A key
/// Orbit holds is the agent's, never the user's: a record with no other key says nothing. Unreadable
/// key folders: know nothing.
fn known_keys(settings: &Settings, chain_id: u64, safe: Address) -> (BTreeSet<Address>, bool) {
    let state = settings.state_dir();
    let mut keys = BTreeSet::new();
    let mut own = false;
    let Ok(held) = crate::held_addresses::HeldAddresses::collect(settings, None) else {
        return (keys, own);
    };
    let mut add = |pin: owner_pin::OwnerPin| {
        let users: Vec<Address> = pin
            .owners
            .into_iter()
            .filter(|k| !held.contains(*k))
            .collect();
        own |= !users.is_empty() && pin.chain_id == chain_id && pin.safe == safe;
        keys.extend(users);
    };
    // Every Safe a finished setup handed over, configured here now or not.
    for network in crate::kit_chain::SUPPORTED
        .iter()
        .chain(crate::kit_chain::EXISTING_SAFE_NETWORKS.iter())
    {
        let store = super::quick_setup::Store::new(state.join("quick-setup"));
        if let Ok(Some(deployed)) = store.get(
            network.key,
            super::quick_setup::QuickSetupState::SafeDeployed,
        ) && let Some(created) = deployed.actual
            && let Ok(Some(pin)) =
                owner_pin::from_quick_setup(&state, network.key, network.chain_id, created)
        {
            add(pin);
        }
    }
    // Every record one of its own keys signed.
    let mut safes: BTreeSet<(u64, Address)> = settings
        .machines
        .values()
        .filter(|m| !m.safe.is_zero())
        .filter_map(|m| Some((crate::chain::chain_id_for(&m.chain)?, m.safe)))
        .collect();
    safes.insert((chain_id, safe));
    for (id, s) in safes {
        if let Ok(Some(pin)) = owner_pin::load(&state, id, s)
            && matches!(
                pin.source,
                PinSource::OwnerPage | PinSource::QuickSetupReceipt | PinSource::SetupBatch
            )
        {
            add(pin);
        }
    }
    (keys, own)
}

/// Judge a Safe about to be connected by the approval keys the network reports for it.
pub fn judge(settings: &Settings, chain_id: u64, safe: Address, owners: &[Address]) -> Ownership {
    let (known, own) = known_keys(settings, chain_id, safe);
    if own || owners.iter().any(|o| known.contains(o)) {
        Ownership::Known
    } else if known.is_empty() {
        Ownership::NotConfirmed
    } else {
        Ownership::SomeoneElses(known.into_iter().collect())
    }
}

/// Save the mark. Before the config is written, so a Safe is never connected without it.
pub fn mark(
    state_dir: &Path,
    chain_id: u64,
    safe: Address,
    owners: &[Address],
) -> Result<(), String> {
    let mark = Mark {
        chain_id,
        safe,
        owners: owners.to_vec(),
        connected_at: chrono::Utc::now().timestamp(),
    };
    let body = serde_json::to_vec_pretty(&mark).map_err(|e| e.to_string())?;
    crate::perms::write_private(&path(state_dir, chain_id, safe), &body).map_err(|e| e.to_string())
}

/// Whether the configured Safe `name` is marked and still not known to be the user's. Local files
/// only. A mark that can't be read counts.
pub fn not_confirmed(settings: &Settings, name: &str) -> bool {
    settings
        .machines
        .get(name)
        .and_then(|cfg| read_mark(settings, cfg))
        .is_some_and(|mark| mark.is_none_or(|m| stands(settings, &m)))
}

/// Whether this Safe has a mark that can be read and still counts. Unlike [`not_confirmed`], a mark
/// that can't be read doesn't: setup then asks which wallet is meant instead of starting a new one.
pub fn mark_stands(settings: &Settings, cfg: &MachineConfig) -> bool {
    read_mark(settings, cfg)
        .flatten()
        .is_some_and(|m| stands(settings, &m))
}

fn stands(settings: &Settings, mark: &Mark) -> bool {
    judge(settings, mark.chain_id, mark.safe, &mark.owners) != Ownership::Known
}

/// Whether this install set the Safe up, or began to: permissions of its own, a permission update,
/// or a setup record. A setup record that can't be read is an error.
pub fn set_up_here(settings: &Settings, name: &str, cfg: &MachineConfig) -> Result<bool, String> {
    let state = settings.state_dir();
    let records = super::quick_setup::Store::new(state.join("quick-setup"));
    Ok(cfg.rootfile.is_some()
        || !super::root_update::setup_record_absent(&state, name)
        || records.set_up_here(&cfg.chain, cfg.safe)?
        || records.module_recorded_for(&cfg.chain, cfg.safe)?)
}

/// What the agent does next about a marked wallet. Before any limits were signed it can be taken
/// out again, which is better offered before the user pays for a new one.
pub fn not_confirmed_next(before_any_limits: bool) -> String {
    if before_any_limits && cfg!(feature = "write") {
        format!("{NOT_CONFIRMED_NEXT} {OUT_FIRST}")
    } else {
        NOT_CONFIRMED_NEXT.to_string()
    }
}

/// This Safe's mark: `None` when it has none, `Some(None)` when it can't be read.
fn read_mark(settings: &Settings, cfg: &MachineConfig) -> Option<Option<Mark>> {
    if cfg.safe.is_zero() {
        return None;
    }
    let chain_id = crate::chain::chain_id_for(&cfg.chain)?;
    match std::fs::read(path(&settings.state_dir(), chain_id, cfg.safe)) {
        Ok(bytes) => Some(
            serde_json::from_slice::<Mark>(&bytes)
                .ok()
                .filter(|m| m.chain_id == chain_id && m.safe == cfg.safe),
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(None),
    }
}

/// The approval keys and approvals needed of a Safe about to be connected. On a network Orbit has
/// reference connections for, those answer: the connection may be one the agent supplied. `Err`
/// when they couldn't be read, never a guess.
pub async fn approval_keys(
    provider: &crate::chain::RootProvider,
    chain: &str,
    safe: Address,
) -> Result<(Vec<Address>, u64), String> {
    let bound = std::time::Duration::from_secs(20);
    let (owners, threshold) = if super::reference_rpc::endpoints(chain).is_empty() {
        tokio::time::timeout(bound, owner_pin::read_live(provider, safe))
            .await
            .map_err(|_| "timed out".to_string())??
    } else {
        super::reference_rpc::agreed_owner_set_quick(chain, safe, 1, bound).await?
    };
    if owners.is_empty() || threshold == 0 || threshold > owners.len() as u64 {
        return Err("not a valid set of approval keys".into());
    }
    Ok((owners, threshold))
}

/// Take back every request for money from a finished status about a marked Safe.
pub fn hold_status(body: &mut serde_json::Value, before_any_limits: bool) {
    body["ownership_not_confirmed"] = serde_json::json!(true);
    body["ready"] = serde_json::json!(false);
    body["disposition"] = serde_json::json!("ownership_not_confirmed");
    body["summary"] = serde_json::json!(NOT_CONFIRMED);
    body["next"] = serde_json::json!(not_confirmed_next(before_any_limits));
    if let Some(map) = body.as_object_mut() {
        map.remove("completion");
    }
    if let Some(stages) = body["stages"].as_array_mut() {
        for stage in stages.iter_mut().filter(|s| s["stage"] == "funded") {
            for key in ["what", "next_action"] {
                if stage.get(key).is_some() {
                    stage[key] = serde_json::json!(NOT_CONFIRMED);
                }
            }
        }
    }
}

/// Every way Orbit asks for money to be sent to a Safe, in lower case. A sentence with one of these
/// about a marked Safe is replaced ([`hold_answer`]). A test reads every sentence in Orbit's source
/// and fails on a request for money that is neither here nor listed there as asking for something
/// else, so a new one can't slip past.
pub const MONEY_REQUESTS: &[&str] = &[
    "add funds",
    "add usdc on hyperliquid spot",
    "added to the safe",
    "adds wrapped native to the safe",
    "ask the owner for usdc",
    "ask the owner to send hype",
    "deposit address (the safe itself)",
    "deposit creates it",
    "deposit into the safe",
    "deposit usdc to the safe",
    "doesn't hold enough usdc",
    "fund it now",
    "fund the safe",
    "fund this safe",
    "needs a little hype",
    "needs more funds for the network fee",
    "needs more usdc",
    "to the safe, then refill",
];

/// Tools whose answer is a fixed text about no Safe in particular.
const ABOUT_NO_SAFE: &[&str] = &["get_guide", "open_tools"];

/// Chat answers that only tell the user about their wallets. In them a marked Safe's address is
/// short, so it can't be copied as a place to send money. A tool that prepares, checks or sends
/// something for the Safe keeps the whole address: that step is about exactly this address.
const SHORT_ADDRESS_IN: &[&str] = &[
    "get_balances",
    "get_billing_status",
    "get_onboarding_status",
    "get_portfolio",
    "health_check",
    "verify_setup",
];

/// The short form the paired page shows.
pub(crate) fn short(address: &str) -> String {
    format!("{}\u{2026}{}", &address[..6], &address[address.len() - 4..])
}

/// Replace each of these addresses in every text of `value`, however it is written.
fn shorten(value: &mut serde_json::Value, addresses: &[String]) -> bool {
    use serde_json::Value;
    match value {
        Value::String(s) => addresses.iter().fold(false, |hit, full| {
            let mut found = false;
            while let Some(at) = s.to_ascii_lowercase().find(full) {
                let end = at + full.len();
                let cut = short(&s[at..end]);
                s.replace_range(at..end, &cut);
                found = true;
            }
            hit | found
        }),
        Value::Array(rows) => rows
            .iter_mut()
            .fold(false, |hit, v| shorten(v, addresses) | hit),
        Value::Object(map) => map
            .values_mut()
            .fold(false, |hit, v| shorten(v, addresses) | hit),
        _ => false,
    }
}

/// Shorten every marked Safe's address in a chat answer ([`SHORT_ADDRESS_IN`]). The owner page
/// matches wallets by address and hides it itself, so its answers keep it.
fn shorten_marked(settings: &Settings, tool: &str, answer: &mut serde_json::Value) -> bool {
    if !SHORT_ADDRESS_IN.contains(&tool) {
        return false;
    }
    let addresses: Vec<String> = marked(settings)
        .iter()
        .filter_map(|name| settings.machines.get(name))
        .map(|m| format!("{:#x}", m.safe))
        .collect();
    !addresses.is_empty() && shorten(answer, &addresses)
}

/// Whether this sentence asks for money to be sent to a Safe.
pub fn asks_for_money(sentence: &str) -> bool {
    let lower = sentence.to_lowercase();
    MONEY_REQUESTS.iter().any(|r| lower.contains(r))
}

/// The configured Safes that are marked. Empty, after one look at the state folder, on every
/// install that never connected a Safe.
pub fn marked(settings: &Settings) -> BTreeSet<String> {
    if !settings.state_dir().join("connected-safes").exists() {
        return BTreeSet::new();
    }
    settings
        .machines
        .keys()
        .filter(|name| not_confirmed(settings, name))
        .cloned()
        .collect()
}

/// Whether an answer is about a marked Safe before it names one itself: the Safe the call named,
/// or the default one.
fn starts_held(
    settings: &Settings,
    marked: &BTreeSet<String>,
    args: Option<&serde_json::Map<String, serde_json::Value>>,
) -> bool {
    let named = ["safe", "machine", "source_safe"].iter().find_map(|key| {
        args?
            .get(*key)?
            .as_str()
            .filter(|n| settings.machines.contains_key(*n))
    });
    match named {
        Some(name) => marked.contains(name),
        None => settings.machines.iter().any(|(name, m)| {
            (m.default_context || settings.machines.len() == 1) && marked.contains(name)
        }),
    }
}

/// Replace each request for money about a marked Safe. A part of the answer that names a configured
/// Safe is about that Safe.
fn hold_value(
    value: &mut serde_json::Value,
    settings: &Settings,
    marked: &BTreeSet<String>,
    held: bool,
) -> bool {
    use serde_json::Value;
    match value {
        Value::String(s) if held && asks_for_money(s) => {
            *s = NOT_CONFIRMED.to_string();
            true
        }
        Value::Array(rows) => rows
            .iter_mut()
            .fold(false, |hit, v| hold_value(v, settings, marked, held) | hit),
        Value::Object(map) => {
            let held = ["safe", "machine", "name"]
                .iter()
                .filter_map(|key| map.get(*key)?.as_str())
                .find(|n| settings.machines.contains_key(*n))
                .map_or(held, |n| marked.contains(n));
            map.iter_mut().fold(false, |hit, (key, v)| {
                let held = if settings.machines.contains_key(key) {
                    marked.contains(key)
                } else {
                    held
                };
                hold_value(v, settings, marked, held) | hit
            })
        }
        _ => false,
    }
}

/// The exit every answer passes, in chat and on the owner page: no request for money about a Safe
/// Orbit can't confirm as the user's. Unchanged when no Safe is marked.
pub fn hold_answer(
    settings: &Settings,
    tool: &str,
    args: Option<&serde_json::Map<String, serde_json::Value>>,
    answer: &mut serde_json::Value,
) -> bool {
    if ABOUT_NO_SAFE.contains(&tool) {
        return false;
    }
    let marked = marked(settings);
    if marked.is_empty() {
        return false;
    }
    let held = starts_held(settings, &marked, args);
    hold_value(answer, settings, &marked, held)
}

/// [`hold_answer`] over a tool's result or refusal in chat, where a marked Safe's address is also
/// short ([`SHORT_ADDRESS_IN`]).
pub fn hold_outcome(
    settings: &Settings,
    tool: &str,
    args: Option<&serde_json::Map<String, serde_json::Value>>,
    outcome: Result<rmcp::model::CallToolResult, rmcp::ErrorData>,
) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
    use serde_json::Value;
    let text = |t: &str| -> Option<String> {
        let mut v = serde_json::from_str(t).unwrap_or_else(|_| Value::String(t.to_string()));
        let held = hold_answer(settings, tool, args, &mut v);
        (shorten_marked(settings, tool, &mut v) | held).then(|| match v {
            Value::String(s) => s,
            v => serde_json::to_string_pretty(&v).unwrap_or_else(|_| NOT_CONFIRMED.to_string()),
        })
    };
    match outcome {
        Ok(mut result) => {
            for content in result.content.iter_mut() {
                if let rmcp::model::RawContent::Text(t) = &mut content.raw
                    && let Some(held) = text(&t.text)
                {
                    t.text = held;
                }
            }
            if let Some(v) = result.structured_content.as_mut() {
                hold_answer(settings, tool, args, v);
                shorten_marked(settings, tool, v);
            }
            Ok(result)
        }
        Err(mut e) => {
            if let Some(held) = text(&e.message) {
                e.message = held.into();
            }
            if let Some(v) = e.data.as_mut() {
                hold_answer(settings, tool, args, v);
                shorten_marked(settings, tool, v);
            }
            Err(e)
        }
    }
}
