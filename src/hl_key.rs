//! DIA-3417: Orbit's own Hyperliquid key, kept apart from the operator.
//!
//! A Hyperliquid agent (an "API wallet" the Safe registers with CoreWriter action 9) can place
//! orders on the Safe's Hyperliquid account, which the Safe module does not limit. Orbit used to
//! register its operator, the module key, for that. Since 0.1.16 it registers a key of its own,
//! `<state>/keystore/hyperliquid.json`, created the first time a registration names Orbit's wallet.
//! The operator is never put in a registration batch again.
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

/// Where Orbit's Hyperliquid key lives, given a state directory.
pub fn key_path(state_dir: &Path) -> PathBuf {
    state_dir.join("keystore").join("hyperliquid.json")
}

/// The public address the key records, read without its passphrase. `None` before it exists.
pub fn key_address(state_dir: &Path) -> Option<Address> {
    crate::settings::keystore_recorded_address(&key_path(state_dir))
}

/// The signer config for the key: the keystore and the passphrase file beside it.
pub fn signer_config(state_dir: &Path) -> crate::settings::SignerConfig {
    let path = key_path(state_dir);
    crate::settings::SignerConfig::Keystore(crate::settings::KeystoreSignerConfig {
        passphrase_file: Some(path.with_extension("pass")),
        path,
        passphrase_env: None,
        keychain_service: None,
    })
}

/// Create the key when it does not exist yet; return its address. Never touches `[signer]`.
#[cfg(feature = "write")]
pub fn ensure(state_dir: &Path, cfg_path: &Path) -> Result<Address, String> {
    if let Some(address) = key_address(state_dir) {
        return Ok(address);
    }
    let made = crate::keystore_wizard::provision(
        &state_dir.join("keystore"),
        &crate::keystore_wizard::HYPERLIQUID,
        None,
        cfg_path,
        chrono::Utc::now().timestamp(),
    );
    match made {
        Ok(p) => Ok(p.address),
        // Another call created it in between: that key is the one.
        Err(e) => key_address(state_dir).ok_or_else(|| crate::redact::scrub(&e.to_string())),
    }
}

/// Orbit's Hyperliquid identity for one Safe: the address that signs for it, and whether that is
/// the operator (a registration from before 0.1.16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub address: Address,
    pub legacy_operator: bool,
}

/// Which of Orbit's wallets acts for a Safe. With Hyperliquid's list of the Safe's agents: the
/// separate key when it is listed, else the operator when it is listed (legacy), else the separate
/// key when it exists, else the operator. Without the list (a read failed or wasn't made): the
/// separate key when it exists, else the operator.
pub fn identity(
    key: Option<Address>,
    operator: Option<Address>,
    listed: Option<&[ExtraAgent]>,
) -> Option<Identity> {
    let on = |a: Option<Address>| {
        a.filter(|a| listed.is_some_and(|l| l.iter().any(|x| x.address == *a)))
    };
    let as_key = |address| Identity {
        address,
        legacy_operator: false,
    };
    let as_operator = |address| Identity {
        address,
        legacy_operator: true,
    };
    on(key)
        .map(as_key)
        .or_else(|| on(operator).map(as_operator))
        .or_else(|| key.map(as_key))
        .or_else(|| operator.map(as_operator))
}

/// Whether Hyperliquid lists the operator as one of the Safe's agents.
pub fn operator_is_agent(operator: Option<Address>, listed: &[ExtraAgent]) -> bool {
    operator.is_some_and(|op| listed.iter().any(|a| a.address == op))
}

#[cfg(feature = "write")]
/// What the switch batch does about the operator's listings (owner Q6).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwitchPlan {
    /// Hyperliquid lists the operator for this Safe: registering the key is the switch.
    pub operator_listed: bool,
    /// The names removed in the same batch (approving the zero address under each).
    pub removals: Vec<String>,
    /// Names the batch can't remove: the operator stays registered there.
    pub left: Vec<String>,
}

#[cfg(feature = "write")]
impl SwitchPlan {
    /// The batch removes the operator under every name Hyperliquid lists it.
    pub fn complete(&self) -> bool {
        self.operator_listed && self.left.is_empty()
    }
}

#[cfg(feature = "write")]
/// The operator's listings and what the switch batch does with each: the reserved name is taken by
/// the separate key, which Hyperliquid documents as replacing that entry (a zero-address removal of
/// the same name in the same batch would race the registration); every other name is removed by
/// approving the zero address under it; a name that can't be sent stays, and is said.
pub fn switch_plan(listed: &[ExtraAgent], operator: Option<Address>) -> SwitchPlan {
    let mut plan = SwitchPlan::default();
    let Some(op) = operator else {
        return plan;
    };
    for a in listed.iter().filter(|a| a.address == op) {
        plan.operator_listed = true;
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

#[cfg(feature = "write")]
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
        let (key, op) = (Some(k1), Some(o2));
        let id = |k, o, l: Option<&[ExtraAgent]>| identity(k, o, l).unwrap();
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
        assert!(id(None, op, None).legacy_operator);
        assert_eq!(identity(None, None, None), None);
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
        let plan = switch_plan(
            &[named("safe-operator"), named("trader"), agent(9)],
            Some(op),
        );
        assert!(plan.complete());
        assert_eq!(plan.removals, vec!["trader".to_string()]);
        let plan = switch_plan(&[named("safe-operator"), named("")], Some(op));
        assert!(!plan.complete());
        assert_eq!(plan.left, vec![String::new()]);
        assert!(switch_partial(&plan.left).contains("stays registered"));
        assert_eq!(switch_plan(&[agent(9)], Some(op)), SwitchPlan::default());
        // The status reads the list again: the main key is gone only when no name lists it.
        assert!(operator_is_agent(Some(op), &[named("trader")]));
        assert!(!operator_is_agent(Some(op), &[agent(9)]));
    }

    /// Made once, never over an existing key, and never wired into `[signer]`.
    #[cfg(feature = "write")]
    #[test]
    fn the_key_is_made_once_and_never_becomes_orbits_signer() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.toml");
        std::fs::write(&cfg, "[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n").unwrap();
        let a = ensure(dir.path(), &cfg).unwrap();
        assert_eq!(key_address(dir.path()), Some(a));
        assert_eq!(ensure(dir.path(), &cfg).unwrap(), a, "the same key again");
        let config = std::fs::read_to_string(&cfg).unwrap();
        assert!(!config.contains("[signer]"), "{config}");
        assert!(!config.contains("hyperliquid"), "{config}");
        assert!(dir.path().join("keystore/hyperliquid.pass").exists());
        // No one makes it by hand.
        assert!(crate::keystore_wizard::parse_role(Some("hyperliquid")).is_err());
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
