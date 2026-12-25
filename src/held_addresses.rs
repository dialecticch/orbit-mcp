//! The wallets Orbit itself holds keys for on this computer.
//!
//! The agent wallet (operator), the guardian, and every proposal key, on
//! every network. None of them may be the recipient of a transfer permission
//! the owner signs: a permission that pays a wallet whose key sits beside
//! Orbit is a permission to pay whoever holds that key.
//!
//! Read fail-closed. A wallet file Orbit cannot read is not "no wallet": the
//! check refuses, so a recipient is never accepted on a list Orbit could not
//! finish reading. Only public addresses are read; no key material, no
//! passphrase, and no file contents ever reach a message.
//!
//! Gas Top Up's own operator and guardian rows are its purpose, so that
//! package passes them as `allowed` (see [`HeldAddresses::refuse_except`]).

use crate::{Error, Result, settings::Settings};
use alloy::primitives::Address;
use std::{collections::BTreeSet, path::Path};

/// The owner's words when a recipient is one of Orbit's own wallets.
pub const REFUSED: &str = "This recipient is a wallet Orbit keeps on this computer (your agent, guardian or proposal key). Choose an address that you control instead.";

/// The owner's words when a recipient is a wallet configured as this setup's
/// agent or guardian, which may be held elsewhere (a hardware wallet declared as
/// guardian, say). Refused all the same: it is a role, not a destination.
pub const REFUSED_ROLE: &str = "This recipient is set up as your agent's or guardian's wallet, so it can't also receive transfers. Choose another address that you control.";

/// The owner's words when Orbit could not read its own wallet list.
pub const UNREADABLE: &str = "Orbit couldn't read the list of wallets it keeps on this computer, so it can't check this recipient. Nothing was saved. Try again, or ask your agent for help.";

/// The wallets Orbit holds keys for (`held`) and the addresses configured as
/// an agent or guardian role whose key Orbit may not hold (`roles`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeldAddresses {
    held: BTreeSet<Address>,
    roles: BTreeSet<Address>,
}

impl HeldAddresses {
    /// Every address Orbit holds a key for, from config and the state dir,
    /// plus every configured agent or guardian address.
    /// `live_operator` is the running signer's address (write build).
    pub fn collect(settings: &Settings, live_operator: Option<Address>) -> Result<Self> {
        let state = settings.state_dir();
        let mut held = BTreeSet::new();
        let mut roles = BTreeSet::new();
        held.extend(live_operator);
        for cfg in settings.machines.values() {
            roles.extend(cfg.operator_address);
            match crate::settings::guardian_address_for(cfg, &state) {
                Some(g) if g.source == crate::settings::GuardianSource::Keystore => {
                    held.insert(g.address);
                }
                Some(g) => {
                    roles.insert(g.address);
                }
                None => {}
            }
        }
        if let crate::settings::SignerConfig::Keystore(k) = &settings.signer {
            held.extend(recorded(&k.path)?);
        }
        held.extend(keystores(&state.join("keystore"))?);
        // Orbit's Hyperliquid keys, one or more per Safe (`hl_key`).
        for safe in subdirectories(&state.join("keystore").join("hyperliquid"))? {
            for number in subdirectories(&safe)? {
                held.extend(keystores(&number)?);
            }
        }
        held.extend(proposer_keys(&state.join("proposer-keys"))?);
        held.extend(watchdog_guardian(&state)?);
        held.remove(&Address::ZERO);
        roles.remove(&Address::ZERO);
        Ok(Self { held, roles })
    }

    /// For tests and callers that already hold the set (all held keys).
    pub fn from_addresses(addresses: impl IntoIterator<Item = Address>) -> Self {
        Self {
            held: addresses.into_iter().filter(|a| !a.is_zero()).collect(),
            roles: BTreeSet::new(),
        }
    }

    /// Every one of them, held or configured as a role.
    pub fn all(&self) -> BTreeSet<Address> {
        self.held.union(&self.roles).copied().collect()
    }

    pub fn contains(&self, address: Address) -> bool {
        self.held.contains(&address) || self.roles.contains(&address)
    }

    /// The owner's words for refusing `recipient`, if it is refused.
    fn reason(&self, recipient: Address) -> Option<&'static str> {
        if self.held.contains(&recipient) {
            Some(REFUSED)
        } else if self.roles.contains(&recipient) {
            Some(REFUSED_ROLE)
        } else {
            None
        }
    }

    /// Refuse `recipient` when Orbit holds its key or it is a configured role.
    pub fn refuse(&self, recipient: Address) -> Result<()> {
        self.refuse_except(recipient, &[])
    }

    /// [`HeldAddresses::refuse`], unless `recipient` is one of `allowed`
    /// (Gas Top Up's own operator and guardian rows).
    pub fn refuse_except(&self, recipient: Address, allowed: &[Address]) -> Result<()> {
        match self.reason(recipient) {
            Some(why) if !allowed.contains(&recipient) => Err(Error::InvalidParams(why.into())),
            _ => Ok(()),
        }
    }
}

/// No `addRecipient` call in a batch for `module` may allow one of Orbit's own
/// wallets as a bridge recipient. The recipient is the call's second argument.
pub fn refuse_bridge_calls(
    held: &HeldAddresses,
    calls: &[crate::owner_tx::OwnerCall],
    module: Address,
) -> Result<()> {
    for call in calls
        .iter()
        .filter(|c| c.to == module && c.sig == "addRecipient(uint256,address)")
    {
        let recipient = call
            .args
            .get(1)
            .and_then(|a| a.parse::<Address>().ok())
            .ok_or_else(|| Error::InvalidParams(UNREADABLE.into()))?;
        held.refuse(recipient)?;
    }
    Ok(())
}

/// The same rule for callers with plain-sentence errors (the owner page's
/// module settings): `Err(REFUSED)` for one of Orbit's own wallets,
/// `Err(UNREADABLE)` when the list could not be read.
pub fn refuse_static(
    settings: &Settings,
    live_operator: Option<Address>,
    recipient: Address,
) -> std::result::Result<(), &'static str> {
    let held = HeldAddresses::collect(settings, live_operator).map_err(|_| UNREADABLE)?;
    match held.reason(recipient) {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

fn unreadable() -> Error {
    Error::InvalidParams(UNREADABLE.into())
}

/// The address a keystore file records. Absent file: nothing. Present but
/// without a readable address: refused.
fn recorded(path: &Path) -> Result<Option<Address>> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(unreadable()),
        Ok(_) => crate::settings::keystore_recorded_address(path)
            .map(Some)
            .ok_or_else(unreadable),
    }
}

/// The directories directly in `dir`. A missing directory is empty; an unlistable one is refused.
fn subdirectories(dir: &Path) -> Result<Vec<std::path::PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(unreadable()),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| unreadable())?;
        if entry.file_type().map_err(|_| unreadable())?.is_dir() {
            out.push(entry.path());
        }
    }
    Ok(out)
}

/// `*.json` files directly in `dir`, in a stable order. A missing directory
/// is empty; an unlistable one is refused.
fn json_files(dir: &Path) -> Result<Vec<std::path::PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(unreadable()),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| unreadable())?;
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "json")
            && entry.file_type().map_err(|_| unreadable())?.is_file()
        {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// The guardian keystore a running watchdog uses, when its saved configuration
/// names one at a custom path. No watchdog configuration: none. One that can't
/// be read: refused (fail closed).
fn watchdog_guardian(state: &Path) -> Result<Option<Address>> {
    let file = crate::watchdog_runtime::directory(state).join("watchdog.toml");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(unreadable()),
    };
    let doc: toml::Value = toml::from_str(&text).map_err(|_| unreadable())?;
    match doc
        .get("guardian")
        .and_then(|g| g.get("path"))
        .and_then(toml::Value::as_str)
    {
        Some(path) => recorded(Path::new(path)),
        None => Ok(None),
    }
}

fn keystores(dir: &Path) -> Result<Vec<Address>> {
    json_files(dir)?
        .iter()
        .map(|p| recorded(p)?.ok_or_else(unreadable))
        .collect()
}

/// Proposal keys (`proposer-keys/<chain>-<safe>.json`), on every network.
/// Only the public `address` field is read.
fn proposer_keys(dir: &Path) -> Result<Vec<Address>> {
    json_files(dir)?
        .iter()
        .map(|p| {
            let bytes = std::fs::read(p).map_err(|_| unreadable())?;
            let doc: serde_json::Value =
                serde_json::from_slice(&bytes).map_err(|_| unreadable())?;
            doc.get("address")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<Address>().ok())
                .filter(|a| !a.is_zero())
                .ok_or_else(unreadable)
        })
        .collect()
}

#[cfg(test)]
#[path = "held_addresses_tests.rs"]
mod tests;
