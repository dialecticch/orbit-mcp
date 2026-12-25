//! The last approved connection list per network, and the load gate that keeps it in effect.
//!
//! - `<state_dir>/connections-approved.json` (0600, like the config: the lists can carry
//!   private keys) keeps, per network, the approved list and whether the network is guarded
//!   (it had a Safe). A second copy, `connections-approved.bak.json`, is written with every
//!   change, and a first-use marker (`connections-approved.first-use`) with the first record.
//! - Approved routes write it before the config file changes: `record_rpc_profile` after its
//!   owner gate, and the owner page's save (owner token).
//! - On every load (start, `refresh_state`, the watcher), a guarded network whose file list
//!   differs from its approved entry keeps the approved list; `refresh_state` and
//!   `health_check` say so by network name, never a URL.
//! - Guarded is sticky: a network is guarded once it had a Safe (in the record, the settings
//!   in effect, or the file). Only the owner page's save un-guards it.
//! - A load never overwrites an existing approved entry. A network without a Safe follows
//!   the file in effect; its entry is only added when there is none yet.
//! - Missing or unreadable record (fail closed):
//!   - while running: the approved state held in memory stays in force and is written back,
//!     and the agent and owner page are told the record was changed outside Orbit;
//!   - at start: the second copy is used, with the same warning;
//!   - at start with both copies gone: true first use (no marker) adopts the file silently;
//!     otherwise the file is adopted with the warning, until the owner next saves connections.
//! - Limit: this guards against mistakes and casual edits, not a malicious process running as
//!   the same OS user.
//! - Out of scope: connections set by environment variables, and `[dev_rpc_urls]`.
//! - F3 (0.1.16): a limits signature that first covers a network shows its connections (addresses
//!   without paths, `connections_shown`). On a network with a Safe it writes the approved entry and guards
//!   the network ([`record_by_signature`]). On a network whose Safe isn't created yet it keeps the
//!   list it showed ([`remember_signed`]); when that Safe arrives (a load), the kept list becomes
//!   the approved one, so a list changed on the token alone in between is not used. A network the
//!   signature named without its connections (no room, or unreadable) waits for the owner's wallet
//!   ([`awaiting_owner`]) once its Safe arrives: saving its connections asks for it.

use crate::settings::{Endpoints, Settings};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

pub const FILE: &str = "connections-approved.json";
pub const BACKUP: &str = "connections-approved.bak.json";
pub const FIRST_USE: &str = "connections-approved.first-use";

/// One writer at a time in this process (read-modify-write of one file).
static WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// The approved state this process last read or wrote, per state folder:
/// what stays in force when the files go missing while it runs.
static MEMORY: std::sync::Mutex<Option<HashMap<PathBuf, Record>>> = std::sync::Mutex::new(None);

// Intentionally not Debug: the lists can carry API keys.
#[derive(Serialize, Deserialize, Default, Clone)]
struct Record {
    #[serde(default)]
    chains: BTreeMap<String, Endpoints>,
    /// Networks that had a Safe when approved (sticky).
    #[serde(default)]
    guarded: BTreeSet<String>,
    /// The record was found removed or damaged; cleared by the next
    /// approved change.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    changed_outside: bool,
    /// F3: networks a limits signature named before their Safe existed, with the list it showed
    /// (`None`: named, its connections not shown). Used once, when the network's Safe arrives.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    signed: BTreeMap<String, Option<Vec<String>>>,
    /// F3: guarded networks whose list no owner signature showed; any save asks for the wallet.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    awaiting_owner: BTreeSet<String>,
}

pub fn path(state_dir: &Path) -> PathBuf {
    state_dir.join(FILE)
}

fn backup_path(state_dir: &Path) -> PathBuf {
    state_dir.join(BACKUP)
}

fn marker_path(state_dir: &Path) -> PathBuf {
    state_dir.join(FIRST_USE)
}

/// `Ok(None)`: no file. `Err`: a file that can't be read.
fn read(p: &Path) -> Result<Option<Record>, ()> {
    match std::fs::read(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
        Ok(bytes) => serde_json::from_slice::<Record>(&bytes)
            .map(|r| Some(by_chain_id(r)))
            .map_err(|_| ()),
    }
}

/// The record's key for a config key or alias: the chain id from the chain
/// registry ("base", "Base" and "8453" are one network), else the canonical
/// name for a network the registry doesn't know.
pub fn key(chain: &str) -> String {
    crate::chain::chain_id_for(chain)
        .or_else(|| chain.trim().parse::<u64>().ok())
        .map(|id| id.to_string())
        .unwrap_or_else(|| crate::kit_chain::canonicalize(chain))
}

/// The network's canonical name for a record key, for messages.
fn name_for(id: &str) -> String {
    id.parse::<u64>()
        .ok()
        .and_then(makinax::ext::chains::by_id)
        .map(|c| c.key.to_string())
        .unwrap_or_else(|| id.to_string())
}

/// Rekeys a name-keyed record ("hyperevm") by chain id ("999"). Idempotent. When two names
/// map to one id, the guarded name's entry wins, else the first in name order.
fn by_chain_id(r: Record) -> Record {
    let mut chains = BTreeMap::new();
    let guarded_names = r.guarded.clone();
    let (first, rest): (Vec<_>, Vec<_>) = r
        .chains
        .into_iter()
        .partition(|(k, _)| guarded_names.contains(k));
    for (k, e) in first.into_iter().chain(rest) {
        chains.entry(key(&k)).or_insert(e);
    }
    Record {
        chains,
        guarded: r.guarded.iter().map(|k| key(k)).collect(),
        changed_outside: r.changed_outside,
        signed: r.signed.into_iter().map(|(k, v)| (key(&k), v)).collect(),
        awaiting_owner: r.awaiting_owner.iter().map(|k| key(k)).collect(),
    }
}

fn memory(state_dir: &Path) -> Option<Record> {
    MEMORY
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .and_then(|m| m.get(state_dir).cloned())
}

fn remember(state_dir: &Path, record: &Record) {
    MEMORY
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(state_dir.to_path_buf(), record.clone());
}

#[cfg(test)]
pub(crate) fn forget_memory_for_tests(state_dir: &Path) {
    if let Some(m) = MEMORY.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
        m.remove(state_dir);
    }
}

/// Write the record and its second copy, and remember it.
fn save(state_dir: &Path, record: &Record) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(record)?;
    crate::perms::write_private(&path(state_dir), &bytes)?;
    crate::perms::write_private(&backup_path(state_dir), &bytes)?;
    if !marker_path(state_dir).exists() {
        crate::perms::write_private(
            &marker_path(state_dir),
            chrono::Utc::now().timestamp().to_string().as_bytes(),
        )?;
    }
    remember(state_dir, record);
    Ok(())
}

/// The record as approved routes see it: the file, else this process's
/// memory, else the second copy, else empty.
fn current(state_dir: &Path) -> Record {
    if let Ok(Some(r)) = read(&path(state_dir)) {
        return r;
    }
    memory(state_dir)
        .or_else(|| read(&backup_path(state_dir)).ok().flatten())
        .unwrap_or_default()
}

/// What approved lists are on disk (the file, else its second copy), keyed
/// by [`key`] (chain id).
pub enum Loaded {
    Missing,
    Unreadable,
    Found(BTreeMap<String, Endpoints>),
}

pub fn load(state_dir: &Path) -> Loaded {
    match read(&path(state_dir)) {
        Ok(Some(r)) => Loaded::Found(r.chains),
        first => match read(&backup_path(state_dir)) {
            Ok(Some(r)) => Loaded::Found(r.chains),
            _ if first.is_err() => Loaded::Unreadable,
            _ => Loaded::Missing,
        },
    }
}

fn same(a: &Endpoints, b: &Endpoints) -> bool {
    a.list() == b.list()
}

fn has_safe(settings: &Settings, chain: &str) -> bool {
    let id = key(chain);
    settings
        .machines
        .values()
        .any(|m| !m.safe.is_zero() && key(&m.chain) == id)
}

/// The networks (record keys) in `settings` with a configured Safe.
fn guarded_ids(settings: &Settings) -> BTreeSet<String> {
    settings
        .machines
        .values()
        .filter(|m| !m.safe.is_zero())
        .map(|m| key(&m.chain))
        .collect()
}

/// The config key a network's Safes use, for putting its list back.
fn home_key(id: &str, settings: &[&Settings]) -> String {
    settings
        .iter()
        .flat_map(|s| s.machines.values())
        .find(|m| !m.safe.is_zero() && key(&m.chain) == id)
        .map(|m| m.chain.clone())
        .unwrap_or_else(|| name_for(id))
}

fn skip(settings: &Settings) -> bool {
    cfg!(test) && settings.state_dir.is_none()
}

fn write_entry(
    settings: &Settings,
    chain: &str,
    urls: &[String],
    unguard_without_safe: bool,
    guard: bool,
) -> std::io::Result<Option<Endpoints>> {
    if skip(settings) {
        return Ok(None);
    }
    let state_dir = &settings.state_dir();
    let _w = WRITE.lock().unwrap_or_else(|p| p.into_inner());
    let mut record = current(state_dir);
    let id = key(chain);
    let previous = record
        .chains
        .insert(id.clone(), Endpoints::Many(urls.to_vec()));
    // A guarded network is only written after the owner's wallet (or their limits signature), so
    // nothing waits any more. A list kept for a Safe not created yet is replaced only by another
    // signature: before that Safe exists, saves run on the token alone. So does the setup page's
    // save on a guarded network with no Safe, where a waiting mark stays.
    if has_safe(settings, chain) || guard || unguard_without_safe {
        record.awaiting_owner.remove(&id);
    }
    if guard {
        record.signed.remove(&id);
    }
    if has_safe(settings, chain) || guard {
        record.guarded.insert(id);
    } else if unguard_without_safe {
        record.guarded.remove(&id);
    }
    record.changed_outside = false;
    save(state_dir, &record)?;
    Ok(previous)
}

/// `record_rpc_profile`, after its owner gate: `chain`'s new approved list.
/// Guarded stays guarded. Returns the previous entry, so a caller whose
/// config write then fails can put it back.
pub fn record(
    settings: &Settings,
    chain: &str,
    urls: &[String],
) -> std::io::Result<Option<Endpoints>> {
    write_entry(settings, chain, urls, false, false)
}

/// The owner page's save (owner token): the new approved list, and the only
/// route that un-guards a network that no longer has a Safe.
pub fn record_by_owner(
    settings: &Settings,
    chain: &str,
    urls: &[String],
) -> std::io::Result<Option<Endpoints>> {
    write_entry(settings, chain, urls, true, false)
}

/// F3: a limits signature showed `chain`'s connections (addresses without paths) and bound the exact list: that list
/// is approved and the network guarded, so a later change needs the owner's wallet.
pub fn record_by_signature(
    settings: &Settings,
    chain: &str,
    urls: &[String],
) -> std::io::Result<Option<Endpoints>> {
    write_entry(settings, chain, urls, false, true)
}

/// F3: a limits signature named `chain` before its Safe exists. `Some(list)`: the exact list it
/// showed, approved when the Safe arrives (whatever the list then is); `None`: its connections weren't
/// shown, so its connections wait for the owner's wallet once the Safe arrives.
pub fn remember_signed(
    settings: &Settings,
    chain: &str,
    urls: Option<&[String]>,
) -> std::io::Result<()> {
    if skip(settings) {
        return Ok(());
    }
    let state_dir = &settings.state_dir();
    let _w = WRITE.lock().unwrap_or_else(|p| p.into_inner());
    let mut record = current(state_dir);
    record
        .signed
        .insert(key(chain), urls.map(<[String]>::to_vec));
    save(state_dir, &record)
}

/// F3: a guarded network with a Safe whose connections the signature covering it didn't show.
pub fn mark_awaiting_owner(settings: &Settings, chain: &str) -> std::io::Result<()> {
    if skip(settings) {
        return Ok(());
    }
    let state_dir = &settings.state_dir();
    let _w = WRITE.lock().unwrap_or_else(|p| p.into_inner());
    let mut record = current(state_dir);
    record.awaiting_owner.insert(key(chain));
    save(state_dir, &record)
}

/// F3: `chain`'s connections wait for the owner's wallet: saving them, even unchanged, asks for it.
pub fn awaiting_owner(settings: &Settings, chain: &str) -> bool {
    active(settings)
        && current(&settings.state_dir())
            .awaiting_owner
            .contains(&key(chain))
}

/// F3: the networks (record keys) whose connections wait for the owner's wallet.
pub fn awaiting_owner_ids(settings: &Settings) -> Vec<String> {
    if !active(settings) {
        return Vec::new();
    }
    current(&settings.state_dir())
        .awaiting_owner
        .into_iter()
        .collect()
}

/// Undo [`record`] after the config write it preceded failed.
pub fn restore(settings: &Settings, chain: &str, previous: Option<Endpoints>) {
    if skip(settings) {
        return;
    }
    let state_dir = &settings.state_dir();
    let _w = WRITE.lock().unwrap_or_else(|p| p.into_inner());
    let mut record = current(state_dir);
    match previous {
        Some(p) => record.chains.insert(key(chain), p),
        None => record.chains.remove(&key(chain)),
    };
    if save(state_dir, &record).is_err() {
        tracing::warn!(
            chain,
            "the approved connection record could not be put back after a failed save"
        );
    }
}

/// A guarded network whose Safe is no longer in these settings: the chat
/// route can't tell who must sign, so only the owner page may change it.
pub fn guarded_without_safe(settings: &Settings, chain: &str) -> bool {
    !skip(settings)
        && !has_safe(settings, chain)
        && current(&settings.state_dir()).guarded.contains(&key(chain))
}

/// Whether any network here ever had a Safe (the guarded record is sticky).
pub fn any_guarded(settings: &Settings) -> bool {
    !skip(settings) && !current(&settings.state_dir()).guarded.is_empty()
}

/// Whether only an approved route may change `chain`'s connections: it has
/// a Safe in these settings or in the approved record.
pub fn is_guarded(settings: &Settings, chain: &str) -> bool {
    has_safe(settings, chain)
        || (!skip(settings) && current(&settings.state_dir()).guarded.contains(&key(chain)))
}

/// Connections set through environment variables: the file is not their
/// source, so there is nothing to compare it with.
pub fn environment_managed() -> bool {
    std::env::vars_os().any(|(k, _)| {
        let k = k.to_string_lossy().to_ascii_uppercase();
        k.starts_with("ORBIT") && k.contains("RPC_URLS")
    })
}

fn active(settings: &Settings) -> bool {
    !skip(settings) && !environment_managed()
}

/// What one load found.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Outcome {
    /// Networks whose file list was not used, in name order.
    pub not_used: Vec<String>,
    /// The approved record was removed or damaged outside Orbit.
    pub record_changed: bool,
    /// F3: networks whose connections wait for the owner's wallet, in name order.
    pub awaiting_owner: Vec<String>,
}

/// Apply the gate to settings just loaded from the file. `previous`: the
/// settings in effect before this load (`None` at start).
pub fn enforce(fresh: &mut Settings, previous: Option<&Settings>) -> Outcome {
    if !active(fresh) {
        return Outcome::default();
    }
    let state_dir = fresh.state_dir();
    let _w = WRITE.lock().unwrap_or_else(|p| p.into_inner());
    let primary = read(&path(&state_dir));
    let primary_unreadable = primary.is_err();
    let (mut record, changed, first_use) = match primary {
        Ok(Some(r)) => (r, false, false),
        _ => {
            // Removed or unreadable: fall back, never to "nothing approved".
            let fallback = if previous.is_some() {
                memory(&state_dir).or_else(|| read(&backup_path(&state_dir)).ok().flatten())
            } else {
                read(&backup_path(&state_dir)).ok().flatten()
            };
            match (fallback, previous) {
                (Some(r), _) => (r, true, false),
                (None, Some(prev)) if marker_path(&state_dir).exists() => (
                    by_chain_id(Record {
                        chains: prev.rpc_urls.clone(),
                        guarded: guarded_ids(prev),
                        ..Record::default()
                    }),
                    true,
                    false,
                ),
                (None, _) if marker_path(&state_dir).exists() => (Record::default(), true, false),
                (None, _) => (Record::default(), false, true),
            }
        }
    };
    if changed {
        record.changed_outside = true;
    }
    let mut guarded = record.guarded.clone();
    guarded.extend(guarded_ids(fresh));
    if let Some(prev) = previous {
        guarded.extend(guarded_ids(prev));
    }
    // F3: a network whose Safe arrives now, named earlier by a limits signature. The list that
    // signature showed is the approved one (a list changed on the token alone since is not used);
    // a network it named without its connections waits for the owner's wallet.
    for id in &guarded {
        if record.guarded.contains(id) {
            continue;
        }
        match record.signed.remove(id) {
            Some(Some(list)) => {
                record.chains.insert(id.clone(), Endpoints::Many(list));
                record.awaiting_owner.remove(id);
            }
            Some(None) => {
                record.awaiting_owner.insert(id.clone());
            }
            None => {}
        }
    }
    let homes: Vec<&Settings> = std::iter::once(&*fresh).chain(previous).collect();
    let homes: Vec<(String, String)> = guarded
        .iter()
        .map(|id| (id.clone(), home_key(id, &homes)))
        .collect();
    let mut not_used = BTreeSet::new();
    for (id, home) in &homes {
        // Every config key that names this network: an alias ("8453",
        // "Base") is the same network, never a new one.
        let keys: Vec<String> = fresh
            .rpc_urls
            .keys()
            .filter(|k| key(k) == *id)
            .cloned()
            .collect();
        let approved = record.chains.get(id).cloned().or_else(|| {
            // Seen for the first time: the Safe's own key's list, else the
            // first; any alias holding another list is not adopted.
            keys.iter()
                .find(|k| *k == home)
                .or_else(|| keys.first())
                .and_then(|k| fresh.rpc_urls.get(k).cloned())
        });
        let Some(ok) = approved else {
            continue;
        };
        if keys.is_empty() {
            fresh.rpc_urls.insert(home.clone(), ok.clone());
            not_used.insert(name_for(id));
        }
        for k in &keys {
            if fresh.rpc_urls.get(k).is_none_or(|e| !same(e, &ok)) {
                fresh.rpc_urls.insert(k.clone(), ok.clone());
                not_used.insert(name_for(id));
            }
        }
        record.chains.entry(id.clone()).or_insert(ok);
        record.guarded.insert(id.clone());
    }
    let not_used: Vec<String> = not_used.into_iter().collect();
    // Never overwrite an approved entry; only add the missing ones.
    for (chain, e) in &fresh.rpc_urls {
        record.chains.entry(key(chain)).or_insert_with(|| e.clone());
    }
    // Written when anything changed, including a record still on disk in
    // the name-keyed form (migration).
    let after = serde_json::to_vec_pretty(&record).ok();
    let on_disk = std::fs::read(path(&state_dir)).ok();
    if (first_use || changed || on_disk != after || primary_unreadable)
        && save(&state_dir, &record).is_err()
    {
        tracing::warn!("the approved connection record could not be written");
    } else {
        remember(&state_dir, &record);
    }
    Outcome {
        not_used,
        record_changed: record.changed_outside,
        awaiting_owner: record
            .awaiting_owner
            .iter()
            .filter(|id| guarded.contains(*id))
            .map(|id| name_for(id))
            .collect(),
    }
}

/// The plain sentence for the agent, by network name, never a URL.
pub fn message(chains: &[String]) -> String {
    let names: Vec<String> = chains
        .iter()
        .map(|c| crate::kit_chain::display_name(c))
        .collect();
    format!(
        "Orbit's connection settings for {} were changed outside the approved route and were \
         not used. Orbit keeps using the approved connections, so nothing stopped working.",
        names.join(", ")
    )
}

pub const NEXT_ACTION: &str = "Put the file back, or ask the owner to change connections through \
                               record_rpc_profile / the owner page.";

pub const RECORD_CHANGED: &str = "Orbit's record of the approved connections was removed or \
                                  changed outside Orbit. Orbit keeps using the connections it \
                                  last approved; don't edit Orbit's state files.";

pub const RECORD_CHANGED_NEXT: &str = "Ask the owner to check the connections on the owner page \
                                       (Settings, Networks); saving there confirms them.";

/// `refresh_state.connections_not_used` / `health_check.connections_not_used`.
pub fn report(outcome: &Outcome) -> Option<serde_json::Value> {
    if outcome.not_used.is_empty() && !outcome.record_changed && outcome.awaiting_owner.is_empty() {
        return None;
    }
    let mut message = Vec::new();
    let mut next = Vec::new();
    if !outcome.awaiting_owner.is_empty() {
        message.push(awaiting_message(&outcome.awaiting_owner));
        next.push(AWAITING_NEXT);
    }
    if !outcome.not_used.is_empty() {
        message.push(self::message(&outcome.not_used));
        next.push(NEXT_ACTION);
    }
    if outcome.record_changed {
        message.push(RECORD_CHANGED.to_string());
        next.push(RECORD_CHANGED_NEXT);
    }
    let mut v = serde_json::json!({
        "chains": outcome.not_used,
        "message": message.join(" "),
        "next_action": next.join(" "),
    });
    if outcome.record_changed {
        v["record_changed"] = serde_json::json!(true);
    }
    if !outcome.awaiting_owner.is_empty() {
        v["awaiting_owner"] = serde_json::json!(outcome.awaiting_owner);
    }
    Some(v)
}

/// F3: the plain sentence for networks whose connections wait for the owner, by name, never a URL.
pub fn awaiting_message(chains: &[String]) -> String {
    let names: Vec<String> = chains
        .iter()
        .map(|c| crate::kit_chain::display_name(c))
        .collect();
    format!(
        "The owner's wallet hasn't approved the connections Orbit uses for {} yet.",
        names.join(", ")
    )
}

pub const AWAITING_NEXT: &str = "Ask the owner to approve them with their wallet: on the owner \
                                 page (Settings, Networks, Save), or with record_rpc_profile and \
                                 the same list, which asks for their signature.";

/// The list a signed connection text marks each entry "new" or "unchanged" against: the approved
/// record's list for `chain`. Empty while the network waits for the owner's first approval, or when
/// the record has no list for it, so nothing the owner never approved reads "unchanged". Where
/// Orbit keeps no record (connections set through the environment), the list in effect.
pub fn owner_baseline(settings: &Settings, chain: &str, in_effect: &[String]) -> Vec<String> {
    if !active(settings) {
        return in_effect.to_vec();
    }
    let r = current(&settings.state_dir());
    let id = key(chain);
    if r.awaiting_owner.contains(&id) {
        return Vec::new();
    }
    r.chains.get(&id).map(|e| e.list()).unwrap_or_default()
}

/// For the owner page: whether a guarded `chain`'s saved list is not the
/// approved one.
pub fn differs_from_approved(settings: &Settings, chain: &str, saved: &[String]) -> bool {
    if !active(settings) {
        return false;
    }
    let r = current(&settings.state_dir());
    let id = key(chain);
    r.guarded.contains(&id) && r.chains.get(&id).is_some_and(|a| a.list() != saved)
}

/// For the owner page: the record was found removed or damaged, and no
/// owner save has confirmed the connections since.
pub fn record_changed_outside(settings: &Settings) -> bool {
    active(settings) && current(&settings.state_dir()).changed_outside
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYED: &str = "https://private.invalid/secret-key-123";
    const OTHER: &str = "https://other.invalid/also-secret";

    fn settings(dir: &Path, hyper: &str, with_safe: bool) -> Settings {
        let safe = if with_safe {
            "0x0000000000000000000000000000000000000001"
        } else {
            "0x0000000000000000000000000000000000000000"
        };
        let raw = format!(
            "[rpc_urls]\nhyperevm = \"{hyper}\"\nbase = \"https://base.invalid\"\n\n\
             [safes.h]\nchain = \"hyperevm\"\nsafe = \"{safe}\"\n\
             module = \"0x0000000000000000000000000000000000000002\"\n"
        );
        let mut s: Settings = toml::from_str(&raw).unwrap();
        s.state_dir = Some(dir.to_path_buf());
        s
    }

    fn approved(dir: &Path) -> BTreeMap<String, Endpoints> {
        match load(dir) {
            Loaded::Found(m) => m,
            _ => panic!("no record"),
        }
    }

    fn start(dir: &Path, url: &str, with_safe: bool) -> (Settings, Outcome) {
        let mut s = settings(dir, url, with_safe);
        let o = enforce(&mut s, None);
        (s, o)
    }

    fn delete_all(dir: &Path) {
        let _ = std::fs::remove_file(path(dir));
        let _ = std::fs::remove_file(backup_path(dir));
    }

    #[test]
    fn first_start_adopts_the_current_lists_as_approved_privately() {
        let dir = tempfile::tempdir().unwrap();
        let (_, o) = start(dir.path(), KEYED, true);
        assert_eq!(o, Outcome::default());
        assert_eq!(approved(dir.path())[&key("hyperevm")].list(), vec![KEYED]);
        #[cfg(unix)]
        for p in [
            path(dir.path()),
            backup_path(dir.path()),
            marker_path(dir.path()),
        ] {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{} must be 0600", p.display());
        }
    }

    #[test]
    fn a_file_edit_on_a_network_with_a_safe_is_not_adopted() {
        let dir = tempfile::tempdir().unwrap();
        let (first, _) = start(dir.path(), KEYED, true);
        let mut edited = settings(dir.path(), OTHER, true);
        let o = enforce(&mut edited, Some(&first));
        assert_eq!(o.not_used, vec!["hyperevm".to_string()]);
        assert!(!o.record_changed);
        assert_eq!(edited.rpc_urls["hyperevm"].list(), vec![KEYED]);
        assert_eq!(approved(dir.path())[&key("hyperevm")].list(), vec![KEYED]);
    }

    #[test]
    fn a_network_without_a_safe_follows_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let (first, _) = start(dir.path(), KEYED, false);
        let mut edited = settings(dir.path(), OTHER, false);
        let o = enforce(&mut edited, Some(&first));
        assert!(o.not_used.is_empty());
        assert_eq!(edited.rpc_urls["hyperevm"].list(), vec![OTHER]);
    }

    #[test]
    fn reload_never_overwrites_approved_entry() {
        let dir = tempfile::tempdir().unwrap();
        let (first, _) = start(dir.path(), KEYED, false);
        let mut edited = settings(dir.path(), OTHER, false);
        enforce(&mut edited, Some(&first));
        // In effect: the file (no Safe there). Approved: unchanged.
        assert_eq!(approved(dir.path())[&key("hyperevm")].list(), vec![KEYED]);
        // So a Safe added later on that network starts on the approved list.
        let mut with_safe = settings(dir.path(), OTHER, true);
        let o = enforce(&mut with_safe, Some(&edited));
        assert_eq!(o.not_used, vec!["hyperevm".to_string()]);
        assert_eq!(with_safe.rpc_urls["hyperevm"].list(), vec![KEYED]);
    }

    #[test]
    fn removing_safe_from_file_does_not_unguard() {
        let dir = tempfile::tempdir().unwrap();
        let (first, _) = start(dir.path(), KEYED, true);
        // The Safe is removed from the file (connections unchanged)...
        let mut no_safe = settings(dir.path(), KEYED, false);
        assert!(enforce(&mut no_safe, Some(&first)).not_used.is_empty());
        // ...then, with no Safe in effect, the connections are edited.
        let mut edited = settings(dir.path(), OTHER, false);
        let o = enforce(&mut edited, Some(&no_safe));
        assert_eq!(o.not_used, vec!["hyperevm".to_string()]);
        assert_eq!(edited.rpc_urls["hyperevm"].list(), vec![KEYED]);
        // And at a restart too.
        forget_memory_for_tests(dir.path());
        let (restarted, o) = start(dir.path(), OTHER, false);
        assert_eq!(o.not_used, vec!["hyperevm".to_string()]);
        assert_eq!(restarted.rpc_urls["hyperevm"].list(), vec![KEYED]);
        // The chat route can't change it without a Safe; the owner page can.
        assert!(guarded_without_safe(&restarted, "hyperevm"));
        record_by_owner(&restarted, "hyperevm", &[OTHER.to_string()]).unwrap();
        assert!(!guarded_without_safe(&restarted, "hyperevm"));
    }

    #[test]
    fn an_approved_route_is_adopted_on_the_next_load() {
        let dir = tempfile::tempdir().unwrap();
        let (first, _) = start(dir.path(), KEYED, true);
        record(&first, "hyperevm", &[OTHER.to_string()]).unwrap();
        let mut edited = settings(dir.path(), OTHER, true);
        assert_eq!(enforce(&mut edited, Some(&first)), Outcome::default());
        assert_eq!(edited.rpc_urls["hyperevm"].list(), vec![OTHER]);
    }

    #[test]
    fn restore_puts_the_previous_entry_back() {
        let dir = tempfile::tempdir().unwrap();
        let (first, _) = start(dir.path(), KEYED, true);
        let prev = record(&first, "hyperevm", &[OTHER.to_string()]).unwrap();
        restore(&first, "hyperevm", prev);
        assert_eq!(approved(dir.path())[&key("hyperevm")].list(), vec![KEYED]);
    }

    #[test]
    fn record_deleted_while_running_keeps_approved() {
        let dir = tempfile::tempdir().unwrap();
        let (first, _) = start(dir.path(), KEYED, true);
        delete_all(dir.path());
        let mut edited = settings(dir.path(), OTHER, true);
        let o = enforce(&mut edited, Some(&first));
        assert_eq!(o.not_used, vec!["hyperevm".to_string()]);
        assert!(o.record_changed);
        assert_eq!(edited.rpc_urls["hyperevm"].list(), vec![KEYED]);
        // Written back from memory, and flagged for the owner page.
        assert_eq!(approved(dir.path())[&key("hyperevm")].list(), vec![KEYED]);
        assert!(record_changed_outside(&edited));
        // An unreadable record is the same.
        std::fs::write(path(dir.path()), "not json").unwrap();
        let o = enforce(&mut settings(dir.path(), OTHER, true), Some(&edited));
        assert!(o.record_changed && o.not_used == vec!["hyperevm".to_string()]);
        // An approved change clears the flag.
        record(&edited, "hyperevm", &[KEYED.to_string()]).unwrap();
        assert!(!record_changed_outside(&edited));
    }

    #[test]
    fn record_deleted_before_restart_uses_backup_and_warns() {
        let dir = tempfile::tempdir().unwrap();
        start(dir.path(), KEYED, true);
        std::fs::remove_file(path(dir.path())).unwrap();
        forget_memory_for_tests(dir.path());
        let (restarted, o) = start(dir.path(), OTHER, true);
        assert_eq!(o.not_used, vec!["hyperevm".to_string()]);
        assert!(o.record_changed);
        assert_eq!(restarted.rpc_urls["hyperevm"].list(), vec![KEYED]);
        assert_eq!(approved(dir.path())[&key("hyperevm")].list(), vec![KEYED]);
    }

    #[test]
    fn first_use_adopts_once() {
        let dir = tempfile::tempdir().unwrap();
        let (_, o) = start(dir.path(), KEYED, true);
        assert_eq!(o, Outcome::default(), "true first use is silent");
        assert!(marker_path(dir.path()).exists());
        // Both copies gone before a restart: the file is adopted (nothing
        // else is left), but never silently again.
        delete_all(dir.path());
        forget_memory_for_tests(dir.path());
        let (restarted, o) = start(dir.path(), OTHER, true);
        assert!(o.record_changed);
        assert!(o.not_used.is_empty());
        assert_eq!(restarted.rpc_urls["hyperevm"].list(), vec![OTHER]);
        assert!(record_changed_outside(&restarted));
    }

    #[test]
    fn the_message_names_the_network_never_a_url() {
        let r = report(&Outcome {
            not_used: vec!["hyperevm".to_string()],
            record_changed: false,
            ..Outcome::default()
        })
        .unwrap();
        let text = r.to_string();
        assert!(text.contains("HyperEVM"), "{text}");
        assert!(
            !text.contains("https://") && !text.contains("secret"),
            "{text}"
        );
        assert_eq!(r["next_action"], NEXT_ACTION);
        assert!(r.get("record_changed").is_none());
        let r = report(&Outcome {
            not_used: vec![],
            record_changed: true,
            ..Outcome::default()
        })
        .unwrap();
        assert_eq!(r["record_changed"], true);
        assert_eq!(r["next_action"], RECORD_CHANGED_NEXT);
        assert!(report(&Outcome::default()).is_none());
    }

    /// An alias key ("999" for HyperEVM) is the same guarded network; a list under it is not adopted.
    #[test]
    fn alias_key_for_guarded_chain_not_adopted() {
        let dir = tempfile::tempdir().unwrap();
        let (first, _) = start(dir.path(), KEYED, true);
        for alias in ["999", "HyperEVM"] {
            let mut edited = settings(dir.path(), KEYED, true);
            edited
                .rpc_urls
                .insert(alias.to_string(), Endpoints::One(OTHER.to_string()));
            let o = enforce(&mut edited, Some(&first));
            assert_eq!(o.not_used, vec!["hyperevm".to_string()], "{alias}");
            assert_eq!(edited.rpc_urls[alias].list(), vec![KEYED], "{alias}");
            assert_eq!(edited.rpc_urls["hyperevm"].list(), vec![KEYED]);
        }
        // A guarded network under a new key only, its old key gone: still
        // the approved list.
        let mut renamed = settings(dir.path(), KEYED, true);
        renamed.rpc_urls.remove("hyperevm");
        renamed
            .rpc_urls
            .insert("999".into(), Endpoints::One(OTHER.to_string()));
        let o = enforce(&mut renamed, Some(&first));
        assert_eq!(o.not_used, vec!["hyperevm".to_string()]);
        assert_eq!(renamed.rpc_urls["999"].list(), vec![KEYED]);
        // The record holds one entry per chain id.
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path(dir.path())).unwrap()).unwrap();
        assert!(raw["chains"].get("999").is_some(), "{raw}");
        assert!(raw["chains"].get("hyperevm").is_none(), "{raw}");
        assert!(raw["chains"].get("HyperEVM").is_none(), "{raw}");
    }

    /// A name-keyed record is read by chain id, and rewritten that way.
    #[test]
    fn record_migrates_names_to_chain_ids() {
        let dir = tempfile::tempdir().unwrap();
        let old = serde_json::json!({
            "chains": {"hyperevm": [KEYED], "Base": "https://base.invalid"},
            "guarded": ["hyperevm"],
        });
        std::fs::write(path(dir.path()), old.to_string()).unwrap();
        std::fs::write(marker_path(dir.path()), "1").unwrap();
        let (s, o) = start(dir.path(), OTHER, true);
        assert_eq!(o.not_used, vec!["hyperevm".to_string()]);
        assert!(!o.record_changed);
        assert_eq!(s.rpc_urls["hyperevm"].list(), vec![KEYED]);
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path(dir.path())).unwrap()).unwrap();
        assert_eq!(raw["chains"]["999"], serde_json::json!([KEYED]), "{raw}");
        assert!(raw["chains"].get("8453").is_some(), "{raw}");
        assert!(raw["chains"].get("hyperevm").is_none(), "{raw}");
        assert_eq!(raw["guarded"], serde_json::json!(["999"]), "{raw}");
        assert!(differs_from_approved(&s, "hyperevm", &[OTHER.to_string()]));
        assert!(is_guarded(&s, "999"));
    }

    /// F3: the list a limits signature showed before the Safe existed is approved when the Safe
    /// arrives; unchanged, nothing else is asked.
    #[test]
    fn a_signed_list_is_approved_when_the_safe_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let (before, _) = start(dir.path(), KEYED, false);
        remember_signed(&before, "hyperevm", Some(&[KEYED.to_string()])).unwrap();
        let mut arrived = settings(dir.path(), KEYED, true);
        let o = enforce(&mut arrived, Some(&before));
        assert_eq!(o, Outcome::default());
        assert!(!awaiting_owner(&arrived, "hyperevm"));
        assert!(is_guarded(&arrived, "999"));
        assert_eq!(approved(dir.path())[&key("hyperevm")].list(), vec![KEYED]);
        // Kept once: the record no longer holds it.
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path(dir.path())).unwrap()).unwrap();
        assert!(raw.get("signed").is_none(), "{raw}");
    }

    /// F3: a list changed on the token alone between the signature and the Safe's arrival is not
    /// used; changing it needs the owner's wallet.
    #[test]
    fn a_token_only_change_before_the_safe_arrives_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let (before, _) = start(dir.path(), KEYED, false);
        remember_signed(&before, "hyperevm", Some(&[KEYED.to_string()])).unwrap();
        // The owner page's token-only save, while no Safe guards the network.
        record_by_owner(&before, "hyperevm", &[OTHER.to_string()]).unwrap();
        let mut arrived = settings(dir.path(), OTHER, true);
        let o = enforce(&mut arrived, Some(&before));
        assert_eq!(o.not_used, vec!["hyperevm".to_string()]);
        assert_eq!(arrived.rpc_urls["hyperevm"].list(), vec![KEYED]);
        assert!(differs_from_approved(
            &arrived,
            "hyperevm",
            &[OTHER.to_string()]
        ));
        // Only an approved write (after the owner's wallet) changes it.
        record(&arrived, "hyperevm", &[OTHER.to_string()]).unwrap();
        let mut again = settings(dir.path(), OTHER, true);
        assert_eq!(enforce(&mut again, Some(&arrived)), Outcome::default());
    }

    /// F3: a network the signature named without its connections waits for the owner's wallet once its
    /// Safe arrives, and an approved write ends the wait.
    #[test]
    fn hosts_not_shown_wait_for_the_owner_after_the_safe_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let (before, _) = start(dir.path(), KEYED, false);
        remember_signed(&before, "hyperevm", None).unwrap();
        assert!(!awaiting_owner(&before, "hyperevm"), "no Safe yet");
        let mut arrived = settings(dir.path(), KEYED, true);
        let o = enforce(&mut arrived, Some(&before));
        assert_eq!(o.awaiting_owner, vec!["hyperevm".to_string()]);
        assert!(o.not_used.is_empty());
        assert!(awaiting_owner(&arrived, "hyperevm"));
        let r = report(&o).unwrap();
        assert_eq!(r["awaiting_owner"], serde_json::json!(["hyperevm"]));
        let text = r.to_string();
        assert!(!text.contains("secret-key"), "{text}");
        record(&arrived, "hyperevm", &[KEYED.to_string()]).unwrap();
        assert!(!awaiting_owner(&arrived, "hyperevm"));
        let mut again = settings(dir.path(), KEYED, true);
        assert_eq!(enforce(&mut again, Some(&arrived)), Outcome::default());
    }

    /// F3: a signature that showed a network with a Safe approves and guards its list at once.
    #[test]
    fn record_by_signature_approves_and_guards() {
        let dir = tempfile::tempdir().unwrap();
        let (first, _) = start(dir.path(), KEYED, false);
        mark_awaiting_owner(&first, "hyperevm").unwrap();
        record_by_signature(&first, "hyperevm", &[OTHER.to_string()]).unwrap();
        assert!(!awaiting_owner(&first, "hyperevm"));
        assert!(is_guarded(&first, "999"));
        assert_eq!(approved(dir.path())[&key("hyperevm")].list(), vec![OTHER]);
        let mut edited = settings(dir.path(), KEYED, false);
        let o = enforce(&mut edited, Some(&first));
        assert_eq!(o.not_used, vec!["hyperevm".to_string()]);
        assert_eq!(edited.rpc_urls["hyperevm"].list(), vec![OTHER]);
    }
}
