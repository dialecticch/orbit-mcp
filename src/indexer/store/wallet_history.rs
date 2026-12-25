//! What Orbit read from the network is kept by a wallet's configured name. A name can come to stand
//! for another wallet: one is taken out or renamed, and setup gives its name to a new one. The new
//! wallet then starts a history of its own. The other one's rows are set aside under its address,
//! never deleted, and come back if the name stands for that wallet again.
//!
//! Only what can be read again from the network moves. Orbit's own records (executions, operations,
//! spending, loss observations and trips) stay under the name: they hold limits and pauses, and
//! must not be left behind by an edit of the settings file.
//!
//! Several processes share the store, and one may still hold older settings. Only a process whose
//! settings are the file's current ones moves anything. Any other finds the name taken by another
//! wallet, and neither reads nor saves history under it.

use super::{IndexerStore, SYNCED_EVENT_KINDS};
use crate::settings::{MachineConfig, Settings};
use crate::{Error, Result};
use rusqlite::params;
use std::collections::BTreeMap;

/// `runtime_flags` keys that hold what was found for one wallet, each followed by `:<name>`.
const FLAGS: [&str; 10] = [
    "deploy_block",
    "deploy_block_checked",
    "deploy_block_unchecked",
    "deploy_block_raised",
    "deploy_block_lowered",
    "log_sync_head",
    "log_sync_start",
    "log_sync_stuck",
    "module_switch",
    "rehearsal_seed",
];

fn owner_key(name: &str) -> String {
    format!("history_of:{name}")
}

/// The wallet a config block names; `None` for a placeholder or a network Orbit doesn't know.
fn wallet(cfg: &MachineConfig) -> Option<String> {
    let chain = crate::chain::chain_id_for(&cfg.chain)?;
    (!cfg.safe.is_zero()).then(|| format!("{chain}:{:#x}", cfg.safe))
}

/// The network and address a record names as the wallet it ran for.
fn sent_by(v: &serde_json::Value) -> Option<(&str, alloy::primitives::Address)> {
    let from = v.get(SENT_BY).or_else(|| v.get("activity_provenance"))?;
    let safe = from.get("safe_address")?.as_str()?.parse().ok()?;
    Some((from.get("chain")?.as_str()?, safe))
}

/// The wallet an operation's detail or an execution's result says it ran for.
fn sender(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let (chain, safe) = sent_by(&v)?;
    Some(format!("{}:{safe:#x}", crate::chain::chain_id_for(chain)?))
}

/// A transfer's detail is written anew on every pass; the wallet that sent it stays on it.
pub(super) fn keep_sender(previous: Option<&str>, kind: &str, detail: String) -> String {
    let parse = |s: &str| serde_json::from_str::<serde_json::Value>(s).ok();
    let (Some(old), Some(mut new)) = (previous.and_then(parse), parse(&detail)) else {
        return detail;
    };
    let Some((chain, safe)) = sent_by(&old) else {
        return detail;
    };
    if kind != "bridge" || !new.is_object() || sent_by(&new).is_some() {
        return detail;
    }
    new[SENT_BY] = serde_json::json!({"chain": chain, "safe_address": safe});
    new.to_string()
}

/// Where a transfer's detail names its wallet before (or without) an execution row.
pub(crate) const SENT_BY: &str = "sent_by";

/// The wallets this process's settings name, and the file they were loaded from.
pub(super) struct Named {
    wallets: BTreeMap<String, String>,
    file: std::path::PathBuf,
    digest: Option<String>,
}

impl Named {
    /// Whether the settings file is byte for byte the one these settings were loaded from.
    fn current(&self) -> bool {
        self.digest.is_some()
            && std::fs::read(&self.file)
                .ok()
                .map(|b| crate::settings::config_digest(&b))
                == self.digest
    }
}

/// Never `Error::Rpc`: the poller takes that for a failed connection and may pause the network.
fn other_wallet() -> Error {
    Error::Internal(eyre::eyre!(
        "the saved history under this name belongs to another wallet, so it isn't used. Call refresh_state, or restart Orbit if this stays."
    ))
}

impl IndexerStore {
    /// Give every configured name the history of the wallet it names now. The first time, the
    /// history a name has is taken to be that wallet's. A failure moves nothing and stops nothing
    /// else: the history under a name that changed stays unused, and the next use tries again.
    pub(crate) fn settle_wallet_histories(&self, settings: &Settings) {
        *self.named.borrow_mut() = Some(std::sync::Arc::new(Named {
            wallets: settings
                .machines
                .iter()
                .filter_map(|(name, cfg)| Some((name.clone(), wallet(cfg)?)))
                .collect(),
            file: settings.config_path(),
            digest: settings.loaded_digest.clone(),
        }));
        for name in settings.machines.keys() {
            if let Err(e) = self.settle(name) {
                tracing::warn!(name, error = %e, "the saved history couldn't be matched to this wallet; if the name changed wallets, it has none until it can");
            }
        }
    }

    /// One unit per name, so one that can't be moved holds up no other.
    fn settle(&self, name: &str) -> Result<()> {
        let Some(named) = self.named.borrow().clone() else {
            return Ok(());
        };
        let Some(now) = named.wallets.get(name) else {
            return Ok(());
        };
        let key = owner_key(name);
        if self.get_flag(&key)?.as_ref() == Some(now) || !named.current() {
            return Ok(());
        }
        self.atomically(|store| {
            // Again under the write lock: another process may have loaded a newer file meanwhile.
            if !named.current() {
                return Ok(());
            }
            match store.get_flag(&key)? {
                Some(was) if was == *now => return Ok(()),
                Some(was) => {
                    store.move_history(name, &format!("{name}@{was}"))?;
                    store.move_history(&format!("{name}@{now}"), name)?;
                    tracing::info!(
                        name,
                        "this name stands for another wallet now; its history starts separately"
                    );
                }
                None => {}
            }
            store.set_flag(&key, now)
        })
    }

    /// An error unless the history under `name` is the wallet's these settings name. Every read
    /// and write of history by name asks this first.
    pub(super) fn own_history(&self, name: &str) -> Result<()> {
        let Some(named) = self.named.borrow().clone() else {
            return Ok(());
        };
        let Some(mine) = named.wallets.get(name) else {
            return Ok(());
        };
        let key = owner_key(name);
        if self.get_flag(&key)?.as_ref() == Some(mine) {
            return Ok(());
        }
        self.settle(name)?;
        match self.get_flag(&key)? {
            Some(of) if of != *mine => Err(other_wallet()),
            _ => Ok(()),
        }
    }

    /// Whose history is under `name`, as recorded.
    pub(crate) fn history_owner(&self, name: &str) -> Result<Option<String>> {
        self.get_flag(&owner_key(name))
    }

    /// An error when `name` stands for another wallet than `cfg` by now: a read that began before
    /// the change must not save its result under the name.
    pub(crate) fn still_history_of(&self, name: &str, cfg: &MachineConfig) -> Result<()> {
        match (self.history_owner(name)?, wallet(cfg)) {
            (Some(of), Some(now)) if of != now => Err(other_wallet()),
            _ => Ok(()),
        }
    }

    /// The configured name whose wallet sent `op`, a transfer; the money on its way is that
    /// wallet's, whatever name the row is under. `None` when the sender isn't configured. The
    /// row's own name where nothing recorded names the sender.
    pub(crate) fn transfer_holder(&self, op: &super::OperationRow) -> Result<Option<String>> {
        let own = || Some(op.machine.clone());
        let Some(named) = self.named.borrow().clone() else {
            return Ok(own());
        };
        let sender = match sender(&op.detail_json) {
            Some(sender) => Some(sender),
            // An older transfer's detail may have lost it; what was executed is never rewritten.
            None => self
                .get_execution(&op.id)?
                .and_then(|e| sender(&e.result_json)),
        };
        let Some(sender) = sender else {
            return Ok(own());
        };
        if named.wallets.get(&op.machine) == Some(&sender) {
            return Ok(own());
        }
        // One name only, so a wallet configured twice isn't credited twice.
        Ok(named
            .wallets
            .iter()
            .find(|(_, wallet)| **wallet == sender)
            .map(|(name, _)| name.clone()))
    }

    /// Whether `op` is a transfer `name`'s wallet sent ([`Self::transfer_holder`]): the one rule for
    /// every place that asks for a wallet's own transfers.
    pub(crate) fn own_transfer(&self, op: &super::OperationRow, name: &str) -> Result<bool> {
        Ok(op.kind == "bridge" && self.transfer_holder(op)?.as_deref() == Some(name))
    }

    fn move_history(&self, from: &str, to: &str) -> Result<()> {
        let failed = |e: rusqlite::Error| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("move history: {e}"))
            ))
        };
        let kinds = SYNCED_EVENT_KINDS
            .iter()
            .map(|k| format!("'{k}'"))
            .collect::<Vec<_>>()
            .join(", ");
        // As in `reset`: only what the sync read, never Orbit's own rows.
        let synced = format!(" AND kind IN ({kinds}) AND block > 0");
        // Where the bridge scan stands is kept as checkpoints of its own.
        let scan = crate::bridges::cctp_discover::scan_keys;
        let mut moves: Vec<(&str, &str, String, String)> = [
            ("positions", ""),
            ("checkpoints", ""),
            ("snapshots", ""),
            ("core_points", ""),
            ("interface_detection", ""),
            ("events", synced.as_str()),
        ]
        .map(|(table, only)| (table, only, from.to_string(), to.to_string()))
        .into();
        for (a, b) in scan(from).into_iter().zip(scan(to)) {
            moves.push(("checkpoints", "", a, b));
        }
        for (table, only, from, to) in &moves {
            // Two histories are never merged.
            let taken: bool = self
                .conn
                .query_row(
                    &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE machine = ?1{only})"),
                    params![to],
                    |r| r.get(0),
                )
                .map_err(failed)?;
            if taken {
                return Err(Error::Internal(eyre::eyre!(
                    "move history: {table} already has rows for that wallet"
                )));
            }
            self.conn
                .execute(
                    &format!("UPDATE {table} SET machine = ?2 WHERE machine = ?1{only}"),
                    params![from, to],
                )
                .map_err(failed)?;
        }
        for flag in FLAGS {
            self.conn
                .execute(
                    "UPDATE runtime_flags SET key = ?2 WHERE key = ?1",
                    params![format!("{flag}:{from}"), format!("{flag}:{to}")],
                )
                .map_err(failed)?;
        }
        Ok(())
    }
}
