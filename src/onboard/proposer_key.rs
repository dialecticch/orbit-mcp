//! The propose-only key, one per Safe.
//!
//! A delegate registered with Safe's transaction service can put a transaction
//! in a Safe's queue and nothing else: it is not an owner, so its signature never
//! counts toward the threshold, and it has no on-chain role. The key is generated
//! by Orbit, bound to one Safe on one network, never funded, never an owner, never
//! a module operator.
//!
//! It only signs the one proposal signature over an already-reviewed Safe
//! transaction hash (`tools::checkout_proposal::sign_and_post_reviewed`); nothing
//! in this file signs anything.
//!
//! Stored as a 0600 file in a 0700 directory under the state dir; `doctor`'s
//! credential scan sees it by its `private_key` field. It guards no funds.
//!
//! The key is preferred only once Safe's service has accepted the owner's
//! approval of it (`approved_at`, written by `submit_proposer_signature` on
//! `Registered`); until then [`delegate_for`] answers the operator. A damaged key
//! file counts as no key.

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The label Orbit gives the delegate row on Safe's service.
pub const DELEGATE_LABEL: &str = "Orbit proposer (propose only)";

/// What the owner is told the key can do, in owner words, shared by the approval
/// link, the setup answer and the owner page.
pub const OWNER_KEY_SENTENCE: &str = "This approval lets Orbit put changes in the queue of your Safe, a Safe smart wallet that you control. Orbit's proposal key can only suggest changes; it can never sign, approve or execute anything. You still review and approve every change yourself.";

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct KeyFile {
    schema_version: u32,
    chain_id: u64,
    safe: Address,
    address: Address,
    private_key: String,
    /// Unix seconds when Safe's service accepted the owner's approval of this
    /// key. Absent until then: an unapproved key is never preferred.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approved_at: Option<i64>,
}

/// Never prints the key itself.
impl std::fmt::Debug for KeyFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyFile")
            .field("schema_version", &self.schema_version)
            .field("chain_id", &self.chain_id)
            .field("safe", &self.safe)
            .field("address", &self.address)
            .field("private_key", &"<hidden>")
            .field("approved_at", &self.approved_at)
            .finish()
    }
}

/// Why a key file could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Fault {
    /// The file exists but could not be read (an I/O error): left alone.
    Unreadable(String),
    /// The file was read but is not a usable key for this Safe.
    Damaged(String),
}

impl Fault {
    fn message(self) -> String {
        match self {
            Fault::Unreadable(m) | Fault::Damaged(m) => m,
        }
    }
}

/// Where the key for `safe` on `chain_id` lives. Built only from typed
/// values, so no caller string becomes a path.
pub fn path(state_dir: &Path, chain_id: u64, safe: Address) -> PathBuf {
    state_dir
        .join("proposer-keys")
        .join(format!("{chain_id}-{}.json", hex::encode(safe.as_slice())))
}

fn read(state_dir: &Path, chain_id: u64, safe: Address) -> Result<Option<KeyFile>, Fault> {
    let file = path(state_dir, chain_id, safe);
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(Fault::Unreadable(format!(
                "the proposal key for this Safe could not be read: {e}"
            )));
        }
    };
    // The parse error is not quoted: it could echo part of the file.
    let key: KeyFile = serde_json::from_slice(&bytes)
        .map_err(|_| Fault::Damaged("the proposal key file for this Safe is damaged".into()))?;
    if key.chain_id != chain_id || key.safe != safe {
        return Err(Fault::Damaged(
            "the proposal key file belongs to another Safe; nothing was used".into(),
        ));
    }
    Ok(Some(key))
}

/// The propose-only key's address for this Safe, when Orbit holds one,
/// approved or not. Read-only: available in every build.
pub fn address(state_dir: &Path, chain_id: u64, safe: Address) -> Result<Option<Address>, String> {
    Ok(read(state_dir, chain_id, safe)
        .map_err(Fault::message)?
        .map(|k| k.address))
}

/// The propose-only key's address once Safe's service has accepted the
/// owner's approval of it; `None` for no key, an unapproved key or a damaged
/// file.
#[cfg(not(feature = "write"))]
fn approved_address(state_dir: &Path, chain_id: u64, safe: Address) -> Option<Address> {
    read(state_dir, chain_id, safe)
        .ok()
        .flatten()
        .filter(|k| k.approved_at.is_some())
        .map(|k| k.address)
}

/// The address Safe's service should list as this Safe's delegate: the
/// propose-only key once its approval was accepted, else the operator. A damaged
/// key file answers the operator too, and the delegate check reports what the
/// service says. The proposal path uses the same rule ([`load_approved`]).
pub fn delegate_for(state_dir: &Path, chain_id: u64, safe: Address, operator: Address) -> Address {
    #[cfg(feature = "write")]
    let approved = load_approved(state_dir, chain_id, safe)
        .ok()
        .flatten()
        .map(|k| alloy::signers::Signer::address(&k));
    #[cfg(not(feature = "write"))]
    let approved = approved_address(state_dir, chain_id, safe);
    approved.unwrap_or(operator)
}

#[cfg(feature = "write")]
mod keys {
    use super::*;
    use alloy::signers::local::PrivateKeySigner;

    /// One writer at a time inside this process. Across processes, a new key
    /// is published with a hard link, which never replaces a file that
    /// appeared meanwhile.
    static CREATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn signer_of(key: &KeyFile) -> Result<PrivateKeySigner, Fault> {
        let signer: PrivateKeySigner = key
            .private_key
            .trim_start_matches("0x")
            .parse()
            .map_err(|_| Fault::Damaged("the proposal key for this Safe is damaged".into()))?;
        if signer.address() != key.address {
            return Err(Fault::Damaged(
                "the proposal key for this Safe does not match its address".into(),
            ));
        }
        Ok(signer)
    }

    fn checked(
        state_dir: &Path,
        chain_id: u64,
        safe: Address,
    ) -> Result<Option<(KeyFile, PrivateKeySigner)>, Fault> {
        match read(state_dir, chain_id, safe)? {
            Some(key) => {
                let signer = signer_of(&key)?;
                Ok(Some((key, signer)))
            }
            None => Ok(None),
        }
    }

    /// The key itself, when Orbit holds a usable one for this Safe, approved
    /// or not.
    pub fn load(
        state_dir: &Path,
        chain_id: u64,
        safe: Address,
    ) -> Result<Option<PrivateKeySigner>, String> {
        Ok(checked(state_dir, chain_id, safe)
            .map_err(Fault::message)?
            .map(|(_, s)| s))
    }

    /// The key, only once Safe's service has accepted the owner's approval of
    /// it. This is what proposes: a key that was shown but never approved
    /// never stops the operator (an older Safe) or the file route.
    pub fn load_approved(
        state_dir: &Path,
        chain_id: u64,
        safe: Address,
    ) -> Result<Option<PrivateKeySigner>, String> {
        Ok(checked(state_dir, chain_id, safe)
            .map_err(Fault::message)?
            .filter(|(k, _)| k.approved_at.is_some())
            .map(|(_, s)| s))
    }

    /// Records that Safe's service accepted the owner's approval of the key
    /// at `delegate`. Refuses when the file holds another key.
    pub fn mark_approved(
        state_dir: &Path,
        chain_id: u64,
        safe: Address,
        delegate: Address,
    ) -> Result<(), String> {
        let _one = CREATE.lock().unwrap_or_else(|p| p.into_inner());
        let Some((mut key, _)) = checked(state_dir, chain_id, safe).map_err(Fault::message)? else {
            return Err("Orbit holds no proposal key for this Safe".into());
        };
        if key.address != delegate {
            return Err("the approved key is not the one Orbit holds for this Safe".into());
        }
        if key.approved_at.is_some() {
            return Ok(());
        }
        key.approved_at = Some(chrono::Utc::now().timestamp());
        let bytes = serde_json::to_vec_pretty(&key).map_err(|e| e.to_string())?;
        crate::perms::write_private(&path(state_dir, chain_id, safe), &bytes)
            .map_err(|e| format!("could not save the proposal key: {e}"))
    }

    /// The key for this Safe, created on first use. Never replaces a usable
    /// key: replacing it would silently void an owner's approval. A damaged
    /// file (one that cannot sign) is set aside beside it and a new key is
    /// made, so the owner can approve again.
    pub fn load_or_create(
        state_dir: &Path,
        chain_id: u64,
        safe: Address,
    ) -> Result<PrivateKeySigner, String> {
        let _one = CREATE.lock().unwrap_or_else(|p| p.into_inner());
        let target = path(state_dir, chain_id, safe);
        match checked(state_dir, chain_id, safe) {
            Ok(Some((_, existing))) => return Ok(existing),
            Ok(None) => {}
            Err(Fault::Unreadable(m)) => return Err(m),
            Err(Fault::Damaged(_)) => {
                let aside = target.with_extension(format!(
                    "damaged-{}.json",
                    chrono::Utc::now().timestamp_millis()
                ));
                std::fs::rename(&target, &aside)
                    .map_err(|e| format!("could not set the damaged proposal key aside: {e}"))?;
            }
        }
        let signer = PrivateKeySigner::random();
        let file = KeyFile {
            schema_version: 1,
            chain_id,
            safe,
            address: signer.address(),
            private_key: format!("0x{}", hex::encode(signer.to_bytes())),
            approved_at: None,
        };
        let dir = target.parent().expect("key path has a directory");
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("could not create the proposal key folder: {e}"))?;
        crate::perms::harden_dir(dir)
            .map_err(|e| format!("could not protect the proposal key folder: {e}"))?;
        let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
        // Written whole under a name of its own, then linked into place: a
        // link never replaces a key another Orbit process made meanwhile.
        let staging = target.with_extension(format!("new-{}.json", std::process::id()));
        crate::perms::write_private(&staging, &bytes)
            .map_err(|e| format!("could not save the proposal key: {e}"))?;
        let linked = std::fs::hard_link(&staging, &target);
        let _ = std::fs::remove_file(&staging);
        match linked {
            Ok(()) => Ok(signer),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                load(state_dir, chain_id, safe)?
                    .ok_or_else(|| "could not save the proposal key".to_string())
            }
            Err(e) => Err(format!("could not save the proposal key: {e}")),
        }
    }
}

#[cfg(feature = "write")]
pub use keys::{load, load_approved, load_or_create, mark_approved};

#[cfg(test)]
#[cfg(feature = "write")]
mod tests {
    use super::*;
    use alloy::primitives::address;

    const SAFE: Address = address!("9000000000000000000000000000000000000012");
    const OPERATOR: Address = address!("1111111111111111111111111111111111111111");

    #[test]
    fn one_key_per_safe_created_once_and_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(address(dir.path(), 8453, SAFE).unwrap(), None);
        let first = load_or_create(dir.path(), 8453, SAFE).unwrap();
        let again = load_or_create(dir.path(), 8453, SAFE).unwrap();
        assert_eq!(first.address(), again.address());
        assert_ne!(first.address(), OPERATOR);
        let other_chain = load_or_create(dir.path(), 1, SAFE).unwrap();
        assert_ne!(
            first.address(),
            other_chain.address(),
            "per Safe, per network"
        );
        assert_eq!(
            address(dir.path(), 8453, SAFE).unwrap(),
            Some(first.address())
        );
    }

    #[test]
    fn the_key_file_is_private_and_seen_by_the_credential_scan() {
        let dir = tempfile::tempdir().unwrap();
        load_or_create(dir.path(), 8453, SAFE).unwrap();
        let file = path(dir.path(), 8453, SAFE);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(crate::perms::looks_credential_bearing(&text));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode & crate::perms::FORBIDDEN_BITS, 0, "{mode:o}");
        }
        assert!(crate::perms::loose_credential_files(dir.path()).is_empty());
    }

    #[test]
    fn a_safe_approved_before_154_keeps_the_operator_as_its_delegate() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(delegate_for(dir.path(), 8453, SAFE, OPERATOR), OPERATOR);
        let key = load_or_create(dir.path(), 8453, SAFE).unwrap();
        mark_approved(dir.path(), 8453, SAFE, key.address()).unwrap();
        assert_eq!(
            delegate_for(dir.path(), 8453, SAFE, OPERATOR),
            key.address()
        );
        assert_eq!(
            load_approved(dir.path(), 8453, SAFE)
                .unwrap()
                .map(|k| k.address()),
            Some(key.address())
        );
    }

    /// Showing the approval creates the key, but until Safe's service accepts the
    /// owner's approval the operator stays the delegate and nothing new signs.
    #[test]
    fn a_key_shown_but_never_approved_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let key = load_or_create(dir.path(), 8453, SAFE).unwrap();
        assert_eq!(delegate_for(dir.path(), 8453, SAFE, OPERATOR), OPERATOR);
        assert!(load_approved(dir.path(), 8453, SAFE).unwrap().is_none());
        // Showing it again reuses the same key, still unapproved.
        let again = load_or_create(dir.path(), 8453, SAFE).unwrap();
        assert_eq!(again.address(), key.address());
        assert_eq!(delegate_for(dir.path(), 8453, SAFE, OPERATOR), OPERATOR);
    }

    #[test]
    fn only_the_key_orbit_holds_can_be_marked_approved() {
        let dir = tempfile::tempdir().unwrap();
        assert!(mark_approved(dir.path(), 8453, SAFE, OPERATOR).is_err());
        let key = load_or_create(dir.path(), 8453, SAFE).unwrap();
        assert!(mark_approved(dir.path(), 8453, SAFE, OPERATOR).is_err());
        assert_eq!(delegate_for(dir.path(), 8453, SAFE, OPERATOR), OPERATOR);
        mark_approved(dir.path(), 8453, SAFE, key.address()).unwrap();
        // Approval is per Safe and network.
        assert_eq!(delegate_for(dir.path(), 1, SAFE, OPERATOR), OPERATOR);
        let text = std::fs::read_to_string(path(dir.path(), 8453, SAFE)).unwrap();
        assert!(crate::perms::looks_credential_bearing(&text));
    }

    /// A damaged file is no key: status and proposal agree on the operator, and
    /// showing the approval again sets the file aside and makes a new key.
    #[test]
    fn a_damaged_key_file_counts_as_no_key_and_can_be_replaced() {
        for garbage in [
            "{not json".to_string(),
            serde_json::json!({"schema_version":1,"chain_id":8453,"safe":SAFE,"address":OPERATOR,"private_key":"0xzz","approved_at":1}).to_string(),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let file = path(dir.path(), 8453, SAFE);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            crate::perms::write_private(&file, garbage.as_bytes()).unwrap();
            assert_eq!(delegate_for(dir.path(), 8453, SAFE, OPERATOR), OPERATOR);
            assert!(load_approved(dir.path(), 8453, SAFE).is_err());
            let fresh = load_or_create(dir.path(), 8453, SAFE).unwrap();
            assert_eq!(
                load(dir.path(), 8453, SAFE).unwrap().map(|k| k.address()),
                Some(fresh.address())
            );
            let aside = std::fs::read_dir(file.parent().unwrap())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().contains(".damaged-"))
                .count();
            assert_eq!(aside, 1, "the damaged file is kept aside, not deleted");
        }
    }

    /// The recovery bundle carries the operator and guardian keystores only; a
    /// proposal key guards no funds and is left out.
    #[test]
    fn the_recovery_bundle_leaves_out_proposal_keys() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(&config, "[mcp]\n").unwrap();
        for role in ["operator", "guardian"] {
            crate::keystore_wizard::provision(
                &dir.path().join("keystore"),
                crate::keystore_wizard::parse_role(Some(role)).unwrap(),
                None,
                &config,
                1,
            )
            .unwrap();
        }
        let key = load_or_create(dir.path(), 8453, SAFE).unwrap();
        mark_approved(dir.path(), 8453, SAFE, key.address()).unwrap();
        let (_, bytes) = crate::recovery::download(dir.path()).unwrap();
        let bundle: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let roles: Vec<&str> = bundle["keys"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["operator", "guardian"]);
        let text = String::from_utf8(bytes).unwrap().to_lowercase();
        assert!(!text.contains(&hex::encode(key.to_bytes())));
        assert!(!text.contains(&hex::encode(key.address().as_slice())));
        assert!(!text.contains("proposer-keys"));
    }

    #[test]
    fn debug_output_never_prints_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let key = load_or_create(dir.path(), 8453, SAFE).unwrap();
        let file = read(dir.path(), 8453, SAFE).unwrap().unwrap();
        let shown = format!("{file:?}");
        let secret = hex::encode(key.to_bytes());
        assert!(!shown.contains(&secret), "{shown}");
        assert!(shown.contains("<hidden>"));
    }

    #[test]
    fn a_key_file_for_another_safe_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        load_or_create(dir.path(), 8453, SAFE).unwrap();
        let other = address!("9000000000000000000000000000000000000013");
        std::fs::copy(path(dir.path(), 8453, SAFE), path(dir.path(), 8453, other)).unwrap();
        assert!(load(dir.path(), 8453, other).is_err());
        assert_eq!(delegate_for(dir.path(), 8453, other, OPERATOR), OPERATOR);
    }

    #[test]
    fn the_owner_sentence_says_propose_only_in_owner_words() {
        assert!(OWNER_KEY_SENTENCE.contains("a Safe smart wallet that you control"));
        assert!(OWNER_KEY_SENTENCE.contains("can never sign, approve or execute"));
        for word in ["delegate", "EIP", "0x", "nonce", "hash", "co-owner"] {
            assert!(!OWNER_KEY_SENTENCE.contains(word), "{word}");
        }
    }
}
