//! DIA-3421: a guardian move is done only when the Safe agrees.
//!
//! Moving the protection wallet changes Orbit's settings at once, but the module still lists the
//! old guardian until the owner approves the change in the Safe app (one batch: `addGuardian` for
//! the new one, `removeGuardian` for the old one when it is on chain). This keeps a small record of
//! the last move per Safe, so Settings, `get_onboarding_status` and `health_check` can say whether
//! it is in effect, and keep naming an old guardian the module still lists. The record never says
//! the old guardian was removed: only a chain read does.

use crate::chain::{Providers, RootProvider, module::IMakinaXModule};
use crate::settings::{MachineConfig, Settings};
use alloy::primitives::{Address, keccak256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The owner's last signed move for one Safe: which guardian it replaced and which it names now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoveRecord {
    pub safe: Address,
    pub module: Address,
    /// Guardians Orbit named before (this move's and any earlier move the Safe hadn't approved
    /// yet), to be removed while the module lists them. Never `to`.
    pub previous: Vec<Address>,
    /// The guardian Orbit names after it.
    pub to: Address,
    pub at_unix: i64,
}

/// Settings say this; the agent repeats it.
pub const NOT_IN_EFFECT: &str = "The move isn't in effect yet. Approve it in the Safe app.";
pub const OLD_STILL_ALLOWED: &str =
    "Until then, the previous protection wallet can still pause your agent.";
pub const OLD_STILL_LISTED: &str = "The previous protection wallet can still pause your agent. Approve its removal in the Safe app.";

fn path(state: &Path, machine: &str) -> PathBuf {
    state
        .join("guardian-moves")
        .join(format!("{:x}.json", keccak256(machine.as_bytes())))
}

/// Record a move (best effort is not enough: a failure is returned so the caller can say so).
pub fn record(state: &Path, machine: &str, record: &MoveRecord) -> Result<(), String> {
    let file = path(state, machine);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|_| "Could not record the guardian move")?;
    }
    crate::perms::write_private(
        &file,
        &serde_json::to_vec(record).map_err(|_| "Could not record the guardian move")?,
    )
    .map_err(|_| "Could not record the guardian move".into())
}

/// The last move for `machine`, when one was made for this exact Safe and module.
pub fn read(state: &Path, machine: &str, cfg: &MachineConfig) -> Option<MoveRecord> {
    let bytes = std::fs::read(path(state, machine)).ok()?;
    let record: MoveRecord = serde_json::from_slice(&bytes).ok()?;
    (record.safe == cfg.safe && record.module == cfg.module).then_some(record)
}

/// The guardians a new move replaces: the one named before it, plus the previous ones of an
/// earlier move to that guardian (it may not have been approved yet, so they may still be listed).
pub fn previous_for(
    prior: Option<&MoveRecord>,
    before: Option<Address>,
    to: Address,
) -> Vec<Address> {
    let mut previous: Vec<Address> = before.into_iter().collect();
    if let Some(prior) = prior.filter(|p| Some(p.to) == before) {
        previous.extend(&prior.previous);
    }
    previous.retain(|a| *a != to && !a.is_zero());
    previous.sort();
    previous.dedup();
    previous
}

/// What the module says about one move: `None` for a read that failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observed {
    pub new_authorized: Option<bool>,
    /// Per previous guardian, in record order.
    pub previous_authorized: Vec<Option<bool>>,
}

pub async fn observe(provider: &RootProvider, module: Address, record: &MoveRecord) -> Observed {
    let m = IMakinaXModule::new(module, provider);
    let read = |a: Address| {
        let m = m.clone();
        async move {
            tokio::time::timeout(std::time::Duration::from_secs(10), m.isGuardian(a).call())
                .await
                .ok()
                .and_then(|r| r.ok())
        }
    };
    let mut previous_authorized = Vec::new();
    for old in &record.previous {
        previous_authorized.push(read(*old).await);
    }
    Observed {
        new_authorized: read(record.to).await,
        previous_authorized,
    }
}

/// The status block for one move, from what the module said.
pub fn status(record: &MoveRecord, seen: &Observed) -> Value {
    let in_effect = seen.new_authorized;
    let reads: Vec<(Address, Option<bool>)> = record
        .previous
        .iter()
        .copied()
        .zip(
            seen.previous_authorized
                .iter()
                .copied()
                .chain(std::iter::repeat(None)),
        )
        .collect();
    let still: Vec<String> = reads
        .iter()
        .filter(|(_, r)| *r == Some(true))
        .map(|(a, _)| a.to_checksum(None))
        .collect();
    // True when any is still listed; false only when every one was read as not listed.
    let old_still = if !still.is_empty() {
        Some(true)
    } else if reads.iter().all(|(_, r)| *r == Some(false)) {
        Some(false)
    } else {
        None
    };
    let tell_the_user = match (in_effect, old_still) {
        (Some(false), Some(true)) => Some(format!("{NOT_IN_EFFECT} {OLD_STILL_ALLOWED}")),
        (Some(false), _) => Some(NOT_IN_EFFECT.to_string()),
        (Some(true), Some(true)) => Some(OLD_STILL_LISTED.to_string()),
        _ => None,
    };
    json!({
        "in_effect": in_effect,
        "new_guardian": record.to.to_checksum(None),
        "new_guardian_authorized": seen.new_authorized,
        "old_guardians": record.previous.iter().map(|a| a.to_checksum(None)).collect::<Vec<_>>(),
        // Never "removed" without the chain saying so: null when one could not be read.
        "old_guardian_still_authorized": old_still,
        "old_guardians_still_authorized": still,
        "tell_the_user": tell_the_user,
        "next": if in_effect.is_none() || old_still.is_none() {
            "The module could not be read just now; read again before saying the move is in effect or the old protection wallet is removed."
        } else if in_effect == Some(true) && old_still != Some(true) {
            "Nothing to do: the module lists the new protection wallet."
        } else {
            "Tell the owner to approve the protection wallet change in Pending changes (one approval in the Safe app). Until the module lists the new guardian the move is not in effect; never say the old guardian was removed while old_guardian_still_authorized is true."
        },
    })
}

/// The status of `machine`'s last guardian move, read from its module; `None` without a move.
pub async fn read_status(
    settings: &Settings,
    providers: &Providers,
    machine: &str,
) -> Option<Value> {
    let cfg = settings.machines.get(machine)?;
    let record = read(&settings.state_dir(), machine, cfg)?;
    let seen = match providers.get(&cfg.chain) {
        Ok(provider) => observe(provider, cfg.module, &record).await,
        Err(_) => Observed {
            new_authorized: None,
            previous_authorized: vec![None; record.previous.len()],
        },
    };
    Some(status(&record, &seen))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(from: Option<Address>) -> MoveRecord {
        MoveRecord {
            safe: Address::repeat_byte(1),
            module: Address::repeat_byte(2),
            previous: from.into_iter().collect(),
            to: Address::repeat_byte(3),
            at_unix: 1,
        }
    }
    fn seen(new: Option<bool>, old: Option<bool>) -> Observed {
        Observed {
            new_authorized: new,
            previous_authorized: vec![old],
        }
    }

    #[test]
    fn a_move_is_in_effect_only_when_the_module_lists_the_new_guardian() {
        let old = Some(Address::repeat_byte(4));
        let s = status(&rec(old), &seen(Some(false), Some(true)));
        assert_eq!(s["in_effect"], false);
        assert_eq!(s["old_guardian_still_authorized"], true);
        assert_eq!(
            s["tell_the_user"],
            format!("{NOT_IN_EFFECT} {OLD_STILL_ALLOWED}")
        );
        // Added but the old one is still listed: in effect, and the old one is still reported.
        let s = status(&rec(old), &seen(Some(true), Some(true)));
        assert_eq!(s["in_effect"], true);
        assert_eq!(s["old_guardian_still_authorized"], true);
        assert_eq!(s["tell_the_user"], OLD_STILL_LISTED);
        // Both done: nothing to tell.
        let s = status(&rec(old), &seen(Some(true), Some(false)));
        assert_eq!(s["in_effect"], true);
        assert!(s["tell_the_user"].is_null());
        // Unread: never claims either way.
        let s = status(&rec(old), &seen(None, None));
        assert!(s["in_effect"].is_null());
        assert!(s["old_guardian_still_authorized"].is_null());
        assert!(s["next"].as_str().unwrap().contains("could not be read"));
        // No old guardian: only the new one matters.
        let s = status(&rec(None), &seen(Some(false), None));
        assert_eq!(s["tell_the_user"], NOT_IN_EFFECT);
        assert_eq!(s["old_guardians"], json!([]));
        assert_eq!(s["old_guardian_still_authorized"], false);
    }

    /// A move made before the Safe approved the last one still removes the guardian that one
    /// replaced; moving back to it removes nothing it still needs.
    #[test]
    fn an_unapproved_move_carries_its_previous_guardians() {
        let (g0, a, b) = (
            Address::repeat_byte(0x10),
            Address::repeat_byte(0x11),
            Address::repeat_byte(0x12),
        );
        let first = MoveRecord {
            safe: Address::repeat_byte(1),
            module: Address::repeat_byte(2),
            previous: previous_for(None, Some(g0), a),
            to: a,
            at_unix: 1,
        };
        assert_eq!(first.previous, vec![g0]);
        let mut second = previous_for(Some(&first), Some(a), b);
        second.sort();
        assert_eq!(second, vec![g0, a]);
        assert_eq!(previous_for(Some(&first), Some(a), g0), vec![a]);
    }

    #[test]
    fn the_record_belongs_to_one_safe_and_module() {
        let dir = tempfile::tempdir().unwrap();
        let r = rec(Some(Address::repeat_byte(4)));
        record(dir.path(), "north", &r).unwrap();
        let mut cfg: MachineConfig = toml::from_str(
            r#"chain = "base"
safe = "0x0101010101010101010101010101010101010101"
module = "0x0202020202020202020202020202020202020202"
rootfile = "local:x"
"#,
        )
        .unwrap();
        assert_eq!(read(dir.path(), "north", &cfg), Some(r));
        assert_eq!(read(dir.path(), "south", &cfg), None);
        cfg.module = Address::repeat_byte(9);
        assert_eq!(read(dir.path(), "north", &cfg), None);
    }
}
