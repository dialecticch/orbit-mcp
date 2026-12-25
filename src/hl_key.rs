//! DIA-3417: Orbit's own Hyperliquid key, kept apart from the operator.
//!
//! A Hyperliquid agent (an "API wallet" the Safe registers with CoreWriter action 9) can place
//! orders on the Safe's Hyperliquid account, which the Safe module does not limit. Orbit used to
//! register its operator, the module key, for that. Since 0.1.16 it registers a key of its own, one
//! per Safe, created the first time a registration for that Safe names Orbit's wallet:
//! `<state>/keystore/hyperliquid/<safe>/<n>/hyperliquid.json`. Hyperliquid keeps a named key on one
//! account only, so two Safes never share one. A replaced key keeps its file under its own number
//! and is never registered again. The operator is never put in a registration batch again.
//!
//! The first 0.1.16 release candidates made one key for the whole install,
//! `<state>/keystore/hyperliquid.json`. It still acts for a Safe that lists it, and no new
//! registration names it.
//!
//! An install whose operator is already the Safe's Hyperliquid agent keeps working with it, flagged
//! as legacy (`health_check`, the signer status and Settings), until the owner switches: one Safe
//! approval that removes the operator under each name Hyperliquid lists for it (approving the zero
//! address under that name, `designs/178-hl-agent-removal.md`) and registers the separate key.
//!
//! On the same computer this key is as readable as the operator to a program running as the owner.
//! What it buys is a key the module never trusts, that can be rotated without touching the module,
//! and the alert on orders Orbit didn't send (`hl_monitor`).

use crate::reads::hypercore::ExtraAgent;
use alloy::primitives::Address;
use std::path::{Path, PathBuf};

/// The install-wide key of the first 0.1.16 release candidates.
fn shared_path(state_dir: &Path) -> PathBuf {
    state_dir.join("keystore").join("hyperliquid.json")
}

/// Where one Safe's keys live, one numbered directory each.
fn safe_dir(state_dir: &Path, safe: Address) -> PathBuf {
    state_dir
        .join("keystore")
        .join("hyperliquid")
        .join(format!("{safe:#x}"))
}

/// The numbers already used for a Safe, newest first. Includes one left half-made.
fn numbers(state_dir: &Path, safe: Address) -> Vec<u32> {
    let mut out: Vec<u32> = std::fs::read_dir(safe_dir(state_dir, safe))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect();
    out.sort_unstable_by(|a, b| b.cmp(a));
    out
}

/// Whether there is a key file for this Safe, usable or not: a copy may trade for it. The
/// install-wide key isn't asked about: it says nothing about one Safe. An error when the Safe's
/// folder can't be read.
#[cfg(feature = "write")]
pub fn has_key_file(state_dir: &Path, safe: Address) -> std::io::Result<bool> {
    let absent = |e: &std::io::Error| {
        matches!(
            e.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        )
    };
    let entries = match std::fs::read_dir(safe_dir(state_dir, safe)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    for entry in entries {
        match std::fs::symlink_metadata(entry?.path().join("hyperliquid.json")) {
            Ok(_) => return Ok(true),
            Err(e) if absent(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

/// The public address a key file records, read without its passphrase. `None` before it exists, and
/// for one whose passphrase file is missing (it can't sign).
fn usable(path: &Path) -> Option<Address> {
    path.with_extension("pass")
        .is_file()
        .then(|| crate::settings::keystore_recorded_address(path))?
}

/// A Safe's own keys with their files, newest first.
fn own_keys(state_dir: &Path, safe: Address) -> Vec<(Address, PathBuf)> {
    numbers(state_dir, safe)
        .into_iter()
        .filter_map(|n| {
            let path = safe_dir(state_dir, safe)
                .join(n.to_string())
                .join("hyperliquid.json");
            usable(&path).map(|a| (a, path))
        })
        .collect()
}

/// The key a registration for this Safe names: its newest own key. Never the install-wide one, and
/// never one that was replaced.
pub fn current(state_dir: &Path, safe: Address) -> Option<Address> {
    own_keys(state_dir, safe).first().map(|(a, _)| *a)
}

/// Every key of Orbit's that may be registered for this Safe: its own, newest first, then the
/// install-wide one.
pub fn keys(state_dir: &Path, safe: Address) -> Vec<Address> {
    own_keys(state_dir, safe)
        .into_iter()
        .map(|(a, _)| a)
        .chain(usable(&shared_path(state_dir)))
        .collect()
}

/// The mark beside a key file once Hyperliquid has listed the key.
#[cfg(feature = "write")]
const LISTED_MARK: &str = "listed";

/// Mark each of the Safe's own keys that is in `listed`. Hyperliquid takes a key once: whatever
/// happens to the other records, a marked key is never registered again.
#[cfg(feature = "write")]
pub fn mark_listed(state_dir: &Path, safe: Address, listed: &[Address]) -> Result<(), String> {
    for (_, path) in own_keys(state_dir, safe)
        .into_iter()
        .filter(|(a, _)| listed.contains(a))
    {
        let mark = path.with_file_name(LISTED_MARK);
        if !mark.exists() {
            std::fs::write(&mark, b"").map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// The Safe's own keys Hyperliquid has listed at some point.
#[cfg(feature = "write")]
pub fn once_listed(state_dir: &Path, safe: Address) -> Vec<Address> {
    own_keys(state_dir, safe)
        .into_iter()
        .filter(|(_, path)| path.with_file_name(LISTED_MARK).exists())
        .map(|(a, _)| a)
        .collect()
}

/// The signer config for the key of this Safe's that holds `address`: the keystore and the
/// passphrase file beside it. Another Safe's key is never returned.
pub fn signer_config(
    state_dir: &Path,
    safe: Address,
    address: Address,
) -> Option<crate::settings::SignerConfig> {
    let shared = shared_path(state_dir);
    let path = own_keys(state_dir, safe)
        .into_iter()
        .chain(usable(&shared).map(|a| (a, shared)))
        .find(|(a, _)| *a == address)?
        .1;
    Some(crate::settings::SignerConfig::Keystore(
        crate::settings::KeystoreSignerConfig {
            passphrase_file: Some(path.with_extension("pass")),
            path,
            passphrase_env: None,
            keychain_service: None,
        },
    ))
}

/// One creation at a time, so two requests can't each make a Safe's first key.
#[cfg(feature = "write")]
static CREATING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Create the Safe's key when it has none of its own yet; return its address. Never touches
/// `[signer]`.
#[cfg(feature = "write")]
pub fn ensure(state_dir: &Path, safe: Address, cfg_path: &Path) -> Result<Address, String> {
    let _one = CREATING.lock().unwrap_or_else(|e| e.into_inner());
    match current(state_dir, safe) {
        Some(address) => Ok(address),
        None => create_next(state_dir, safe, cfg_path),
    }
}

/// The key a new registration may name: the Safe's newest own key unless it is in `spent`
/// (Hyperliquid listed it before, or the owner removed it: it never takes such a key again), else a
/// new one. A key prepared for a batch that never ran is used again, so asking twice makes one key.
#[cfg(feature = "write")]
pub fn ensure_fresh(
    state_dir: &Path,
    safe: Address,
    cfg_path: &Path,
    spent: &[Address],
) -> Result<Address, String> {
    let _one = CREATING.lock().unwrap_or_else(|e| e.into_inner());
    match current(state_dir, safe) {
        Some(address) if !spent.contains(&address) => Ok(address),
        _ => create_next(state_dir, safe, cfg_path),
    }
}

/// Make the Safe's next key under a number never used before, so no key file is ever overwritten.
#[cfg(feature = "write")]
fn create_next(state_dir: &Path, safe: Address, cfg_path: &Path) -> Result<Address, String> {
    let next = numbers(state_dir, safe).first().map_or(1, |n| n + 1);
    crate::keystore_wizard::provision(
        &safe_dir(state_dir, safe).join(next.to_string()),
        &crate::keystore_wizard::HYPERLIQUID,
        None,
        cfg_path,
        chrono::Utc::now().timestamp(),
    )
    .map(|p| p.address)
    .map_err(|e| crate::redact::scrub(&e.to_string()))
}

/// Orbit's Hyperliquid identity for one Safe: the address that signs for it, and whether that is
/// the operator (a registration from before 0.1.16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub address: Address,
    pub legacy_operator: bool,
}

/// Which of Orbit's wallets acts for a Safe. `keys`: [`keys`] of that Safe, newest first. With
/// Hyperliquid's list of the Safe's agents: the newest separate key that is listed, else the
/// operator when it is listed (legacy), else the newest separate key, else the operator. Without
/// the list (a read failed or wasn't made): the newest separate key, else the operator.
pub fn identity(
    keys: &[Address],
    operator: Option<Address>,
    listed: Option<&[ExtraAgent]>,
) -> Option<Identity> {
    let on = |a: &Address| listed.is_some_and(|l| l.iter().any(|x| x.address == *a));
    let as_key = |address: &Address| Identity {
        address: *address,
        legacy_operator: false,
    };
    let as_operator = |address| Identity {
        address,
        legacy_operator: true,
    };
    keys.iter()
        .find(|k| on(k))
        .map(as_key)
        .or_else(|| operator.filter(on).map(as_operator))
        .or_else(|| keys.first().map(as_key))
        .or_else(|| operator.map(as_operator))
}

/// Whether Hyperliquid lists the operator as one of the Safe's agents.
pub fn operator_is_agent(operator: Option<Address>, listed: &[ExtraAgent]) -> bool {
    operator.is_some_and(|op| listed.iter().any(|a| a.address == op))
}

#[cfg(feature = "write")]
/// What the batch that registers a new key does about the listings of the wallets it replaces: the
/// operator (the switch, owner Q6), or every older wallet of Orbit's (a replacement).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwitchPlan {
    /// Hyperliquid lists a wallet this batch replaces.
    pub old_listed: bool,
    /// The names removed in the same batch (approving the zero address under each).
    pub removals: Vec<String>,
    /// Names the batch can't remove: the old wallet stays registered there.
    pub left: Vec<String>,
}

#[cfg(feature = "write")]
impl SwitchPlan {
    /// The batch removes the old wallets under every name Hyperliquid lists them.
    pub fn complete(&self) -> bool {
        self.old_listed && self.left.is_empty()
    }
}

#[cfg(feature = "write")]
/// The old wallets' listings and what the batch does with each: the reserved name is taken by
/// the separate key, which Hyperliquid documents as replacing that entry (a zero-address removal of
/// the same name in the same batch would race the registration); every other name is removed by
/// approving the zero address under it; a name that can't be sent stays, and is said.
pub fn switch_plan(listed: &[ExtraAgent], old: &[Address]) -> SwitchPlan {
    let mut plan = SwitchPlan::default();
    for a in listed.iter().filter(|a| old.contains(&a.address)) {
        plan.old_listed = true;
        if crate::owner::hyperliquid_signer::is_reserved(&a.name) {
            continue;
        }
        let bucket = if crate::owner::hyperliquid_signer::valid_name(&a.name)
            && !plan
                .removals
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&a.name))
        {
            &mut plan.removals
        } else {
            &mut plan.left
        };
        bucket.push(a.name.clone());
    }
    plan
}

/// For the owner: the switch batch leaves the main key registered under some names.
pub fn switch_partial(left: &[String]) -> String {
    format!(
        "This approval registers Orbit's separate key, but Orbit's main key stays registered on your Hyperliquid account under {}. Remove it there on Hyperliquid.",
        left.iter()
            .map(|n| if n.is_empty() {
                "no name".to_string()
            } else {
                format!("\"{n}\"")
            })
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// For the owner: replacing Orbit's separate key leaves the old one registered under some names.
pub fn replace_partial(left: &[String]) -> String {
    format!(
        "This approval registers a new key for Orbit, but Orbit's old key stays registered on your Hyperliquid account under {}.",
        quoted_names(left)
    )
}

fn quoted_names(left: &[String]) -> String {
    left.iter()
        .map(|n| {
            if n.is_empty() {
                "no name".to_string()
            } else {
                format!("\"{n}\"")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// For agents (`health_check`, the signer status): the operator is still the Safe's Hyperliquid
/// signer, and what switches it.
pub const LEGACY_OPERATOR_NOTE: &str = "Orbit's main key is also this Safe's Hyperliquid signer. That key can trade the Safe's Hyperliquid account outside the Safe's limits, so a separate key is safer. When the owner wants it, prepare_hyperliquid_signer with Orbit's wallet prepares one Safe approval that registers a separate Hyperliquid key and removes the main key there. Nothing is blocked meanwhile.";

/// For the owner (Settings): the same, in their words.
pub const SWITCH_LINE: &str = "Orbit trades Hyperliquid with its main key. A separate key is safer: one approval in your wallet switches it.";

/// What the switch batch does, for the owner.
pub const SWITCH_PREPARED: &str = "Once you approve this in your wallet, Orbit uses a separate key on Hyperliquid, and its main key is removed there.";

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(byte: u8) -> ExtraAgent {
        ExtraAgent {
            address: Address::repeat_byte(byte),
            name: "n".into(),
            valid_until_ms: None,
            expiry_unreadable: false,
        }
    }

    /// The separate key wins once it is listed or exists; the operator only acts where it alone
    /// is registered, and is then named legacy.
    #[test]
    fn the_separate_key_wins_and_the_operator_is_legacy() {
        let (k1, o2) = (Address::repeat_byte(1), Address::repeat_byte(2));
        let (key, op): (&[Address], _) = (&[k1], Some(o2));
        let id = |k: &[Address], o, l: Option<&[ExtraAgent]>| identity(k, o, l).unwrap();
        // Both listed (a switch whose removal hasn't shown yet): the key.
        let both = [agent(1), agent(2)];
        assert_eq!(id(key, op, Some(&both)).address, k1);
        assert!(!id(key, op, Some(&both)).legacy_operator);
        // Only the operator listed: it acts, flagged.
        let only_op = [agent(2)];
        let legacy = id(key, op, Some(&only_op));
        assert_eq!((legacy.address, legacy.legacy_operator), (o2, true));
        // Neither listed, or no list: the key when it exists.
        assert_eq!(id(key, op, Some(&[])).address, k1);
        assert_eq!(id(key, op, None).address, k1);
        // No key yet: the operator, flagged.
        assert!(id(&[], op, None).legacy_operator);
        assert_eq!(identity(&[], None, None), None);
        // A newer key that isn't listed yet: the older listed one still acts.
        let k3 = Address::repeat_byte(3);
        assert_eq!(id(&[k3, k1], op, Some(&both)).address, k1);
        assert_eq!(id(&[k3, k1], op, Some(&[agent(1), agent(3)])).address, k3);
        assert!(operator_is_agent(op, &only_op));
        assert!(!operator_is_agent(op, &[agent(1)]));
        assert!(!operator_is_agent(None, &only_op));
    }

    #[cfg(feature = "write")]
    /// The switch removes the operator under every name it is listed under; a name it can't
    /// remove is said, and the switch isn't claimed.
    #[test]
    fn the_switch_removes_every_name_the_operator_has() {
        let op = Address::repeat_byte(2);
        let named = |name: &str| ExtraAgent {
            address: op,
            name: name.into(),
            valid_until_ms: None,
            expiry_unreadable: false,
        };
        let plan = switch_plan(&[named("safe-operator"), named("trader"), agent(9)], &[op]);
        assert!(plan.complete());
        assert_eq!(plan.removals, vec!["trader".to_string()]);
        let plan = switch_plan(&[named("safe-operator"), named("")], &[op]);
        assert!(!plan.complete());
        assert_eq!(plan.left, vec![String::new()]);
        assert!(switch_partial(&plan.left).contains("stays registered"));
        assert_eq!(switch_plan(&[agent(9)], &[op]), SwitchPlan::default());
        assert_eq!(switch_plan(&[named("trader")], &[]), SwitchPlan::default());
        // The status reads the list again: the main key is gone only when no name lists it.
        assert!(operator_is_agent(Some(op), &[named("trader")]));
        assert!(!operator_is_agent(Some(op), &[agent(9)]));
    }

    #[cfg(feature = "write")]
    fn install() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.toml");
        std::fs::write(&cfg, "[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n").unwrap();
        (dir, cfg)
    }

    /// Made once, never over an existing key, and never wired into `[signer]`.
    #[cfg(feature = "write")]
    #[test]
    fn the_key_is_made_once_and_never_becomes_orbits_signer() {
        let (dir, cfg) = install();
        let safe = Address::repeat_byte(0x11);
        let a = ensure(dir.path(), safe, &cfg).unwrap();
        assert_eq!(current(dir.path(), safe), Some(a));
        assert_eq!(
            ensure(dir.path(), safe, &cfg).unwrap(),
            a,
            "the same key again"
        );
        let config = std::fs::read_to_string(&cfg).unwrap();
        assert!(!config.contains("[signer]"), "{config}");
        assert!(!config.contains("hyperliquid"), "{config}");
        // No one makes it by hand.
        assert!(crate::keystore_wizard::parse_role(Some("hyperliquid")).is_err());
    }

    /// A replacement names a new key, once: asking again before its batch ran gives the same one. A
    /// key Hyperliquid listed before is never named again, and its file stays.
    #[cfg(feature = "write")]
    #[test]
    fn a_spent_key_is_followed_by_one_new_key() {
        let (dir, cfg) = install();
        let safe = Address::repeat_byte(0x11);
        let a = ensure_fresh(dir.path(), safe, &cfg, &[]).unwrap();
        assert_eq!(ensure(dir.path(), safe, &cfg).unwrap(), a);
        let b = ensure_fresh(dir.path(), safe, &cfg, &[a]).unwrap();
        assert_ne!(a, b);
        assert_eq!(ensure_fresh(dir.path(), safe, &cfg, &[a]).unwrap(), b);
        assert_eq!(keys(dir.path(), safe), vec![b, a]);
        assert!(
            signer_config(dir.path(), safe, a).is_some(),
            "still signs until replaced"
        );
    }

    /// Hyperliquid keeps a named key on one account only: each Safe has its own, and no Safe can
    /// sign with another's.
    #[cfg(feature = "write")]
    #[test]
    fn two_safes_never_share_a_key() {
        let (dir, cfg) = install();
        let (one, two) = (Address::repeat_byte(0x11), Address::repeat_byte(0x22));
        let a = ensure(dir.path(), one, &cfg).unwrap();
        assert_eq!(current(dir.path(), two), None);
        let b = ensure(dir.path(), two, &cfg).unwrap();
        assert_ne!(a, b);
        assert_eq!(keys(dir.path(), one), vec![a]);
        assert_eq!(keys(dir.path(), two), vec![b]);
        assert!(signer_config(dir.path(), one, a).is_some());
        assert!(signer_config(dir.path(), one, b).is_none());
        assert!(signer_config(dir.path(), two, a).is_none());
    }

    /// A key without its passphrase file can't sign: it is neither used nor overwritten.
    #[cfg(feature = "write")]
    #[test]
    fn a_half_made_key_is_skipped_and_kept() {
        let (dir, cfg) = install();
        let safe = Address::repeat_byte(0x11);
        let a = ensure(dir.path(), safe, &cfg).unwrap();
        let first = safe_dir(dir.path(), safe).join("1");
        std::fs::remove_file(first.join("hyperliquid.pass")).unwrap();
        assert_eq!(current(dir.path(), safe), None);
        let b = ensure(dir.path(), safe, &cfg).unwrap();
        assert_ne!(a, b);
        assert!(first.join("hyperliquid.json").exists());
        assert_eq!(keys(dir.path(), safe), vec![b]);
    }

    /// The release candidates' install-wide key still acts where it is listed; a registration names
    /// the Safe's own key instead.
    #[cfg(feature = "write")]
    #[test]
    fn the_install_wide_key_acts_where_listed_and_is_never_registered_again() {
        let (dir, cfg) = install();
        let safe = Address::repeat_byte(0x11);
        let shared = crate::keystore_wizard::provision(
            &dir.path().join("keystore"),
            &crate::keystore_wizard::HYPERLIQUID,
            None,
            &cfg,
            0,
        )
        .unwrap()
        .address;
        assert_eq!(keys(dir.path(), safe), vec![shared]);
        assert_eq!(current(dir.path(), safe), None);
        assert!(signer_config(dir.path(), safe, shared).is_some());
        let own = ensure(dir.path(), safe, &cfg).unwrap();
        assert_ne!(own, shared);
        assert_eq!(keys(dir.path(), safe), vec![own, shared]);
        let listed = [ExtraAgent {
            address: shared,
            name: "safe-operator".into(),
            valid_until_ms: None,
            expiry_unreadable: false,
        }];
        let id = identity(&keys(dir.path(), safe), None, Some(&listed)).unwrap();
        assert_eq!((id.address, id.legacy_operator), (shared, false));
    }

    #[test]
    fn the_words_are_plain() {
        for text in [SWITCH_LINE, SWITCH_PREPARED] {
            assert!(!text.contains('_'), "{text}");
            assert!(
                !text
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|w| w == "Safe"),
                "the page says wallet: {text}"
            );
        }
        assert!(LEGACY_OPERATOR_NOTE.contains("prepare_hyperliquid_signer"));
    }
}
