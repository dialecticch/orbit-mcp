//! Append-only JSONL audit log for every write attempt (accepted, refused, errored).

use std::{
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

use serde::Serialize;

use crate::error::{Error, Result};

#[derive(Debug)]
pub struct AuditLog {
    path: PathBuf,
    writer: Mutex<()>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditOutcome {
    DevSimulated,
    DevBroadcast,
    MainnetBroadcast,
    Refused,
    Errored,
    Simulated,
    SignatureRequested,
    Broadcast,
    Executed,
    PolicyEvaluated,
    /// A person attested an on-chain finding Orbit could not determine itself (resolve_operation).
    Attested,
    ConfirmationQueued,
    ConfirmationApproved,
    ConfirmationRejected,
    MandateProposed,
    MandateActivated,
    /// A global mandate was rolled back: every global-NAV cap removed at once, on a Safe-owner signature.
    MandateDeactivated,
    /// An owner-added transfer target was recorded (add_owner_target): full recipient address, label,
    /// kind/token and surface. Inert until a signed root carries the leaf.
    OwnerTargetAdded,
    /// An owner-added transfer target was removed from the store.
    OwnerTargetRemoved,
    /// An installed package was removed from this Orbit.
    PackageRemoved,
    /// A curator feed credential was stored (register-api-key): curator, key last4 and the validating
    /// endpoint, never the value. Every surface that stores one shares [`crate::credentials::audit_stored`].
    CredentialRegistered,
    /// A curator feed credential was removed (register-api-key --forget).
    CredentialForgotten,
    /// A keystore was created by the headless custody flow: role, path and public address, never the passphrase.
    KeystoreCreated,
    /// A merkle root was composed: the set of instructions the module is permitted to execute.
    RootComposed,
    /// A pending initial package-selection marker was retired. The reason is in params.
    SelectionMarkerRetired,
    /// A waiting, unexecuted first setup batch was set aside so the packages can be chosen again.
    /// The digest and nonce are in params; the files are kept aside. With `permission_update` in
    /// params, a waiting permission update was withdrawn instead; its files stay in place.
    SetupBatchDiscarded,
    /// A discarded first setup batch ran anyway; its kept binding was put back so setup finishes from its own snapshot.
    DiscardedSetupBatchRan,
    /// A self-update run is about to start (who, from where, what was asked). Written before the run
    /// because a successful update may end the process before its outcome row.
    UpdateStarted,
    /// A network pause recorded after a failed reading of the Safe was cleared at send time by a fresh check that agreed.
    NetworkPauseCleared,
}

#[derive(Debug, Serialize)]
struct AuditEntry<'a> {
    timestamp_unix: i64,
    tool: &'a str,
    machine: &'a str,
    mode: &'a str,
    outcome: AuditOutcome,
    /// JSON-stringified params (with secrets sanitized at the call site).
    params_json: &'a str,
    confirm_token: Option<&'a str>,
    tx_hash: Option<&'a str>,
    simulation_id: Option<&'a str>,
    error: Option<&'a str>,
}

impl AuditLog {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
            // The audit trail records every signing decision; its parent (the
            // state dir) must not be world-traversable.
            let _ = crate::perms::harden_dir(parent);
        }
        // Touch to confirm we can write — created 0600, not at umask: the
        // full audit trail readable by any local user contradicts the
        // 0600/0700 posture everywhere else in the state dir.
        Self::append_options().open(path).map_err(|e| {
            Error::Internal(eyre::eyre!(
                "{}",
                crate::redact::scrub(&format!("audit log open {}: {}", path.display(), e))
            ))
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Pre-existing files keep their old mode through OpenOptions —
            // tighten those too.
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(Self {
            path: path.to_path_buf(),
            writer: Mutex::new(()),
        })
    }

    /// Where this trail is written (tests read it back).
    #[cfg(test)]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 0600-at-creation append options (unix); plain create/append elsewhere.
    fn append_options() -> OpenOptions {
        let mut o = OpenOptions::new();
        o.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        o
    }

    pub fn record(
        &self,
        tool: &str,
        machine: &str,
        mode: &str,
        outcome: AuditOutcome,
        params_json: &str,
        confirm_token: Option<&str>,
        tx_hash: Option<&str>,
        simulation_id: Option<&str>,
        error: Option<&str>,
    ) {
        let entry = AuditEntry {
            timestamp_unix: chrono::Utc::now().timestamp(),
            tool,
            machine,
            mode,
            outcome,
            params_json,
            confirm_token,
            tx_hash,
            simulation_id,
            error,
        };
        let _g = self.writer.lock().unwrap();
        let mut f = match Self::append_options().open(&self.path) {
            Ok(f) => f,
            Err(e) => {
                tracing::error!(error = %e, "audit log open for write failed");
                return;
            }
        };
        match serde_json::to_string(&entry) {
            Ok(s) => {
                if let Err(e) = writeln!(f, "{}", s) {
                    tracing::error!(error = %e, "audit log write failed");
                }
            }
            Err(e) => tracing::error!(error = %e, "audit log serialize failed"),
        }
    }
}

#[cfg(all(test, unix))]
mod perm_tests {
    use super::*;

    /// The audit trail records every signing decision — it must never be
    /// created world-readable, and its parent must not be world-traversable.
    /// Stats REAL modes, not content.
    #[test]
    fn the_audit_log_is_0600_in_a_0700_dir() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("state");
        let path = sub.join("audit.jsonl");
        let log = AuditLog::open(&path).unwrap();
        log.record(
            "t",
            "m",
            "mode",
            AuditOutcome::Refused,
            "{}",
            None,
            None,
            None,
            None,
        );
        let fmode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(fmode, 0o600, "audit.jsonl mode {fmode:o}");
        let dmode = std::fs::metadata(&sub).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            dmode & 0o077,
            0,
            "state dir mode {dmode:o} is group/world accessible"
        );

        // A pre-existing loose file is tightened on open, not preserved.
        let loose = sub.join("old-audit.jsonl");
        std::fs::write(&loose, "x").unwrap();
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o644)).unwrap();
        let _ = AuditLog::open(&loose).unwrap();
        let lmode = std::fs::metadata(&loose).unwrap().permissions().mode() & 0o777;
        assert_eq!(lmode, 0o600, "pre-existing file kept mode {lmode:o}");
    }
}
