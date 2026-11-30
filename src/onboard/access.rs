//! Browser reachability is advisory; it never gates the owner server or surface choice.
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const HOST_CAPABILITIES_ENV: &str = "ORBIT_ONBOARDING_CAPABILITIES";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserAccess {
    /// Orbit runs on the user's own browser machine.
    Local,
    /// An existing, supported forward reaches the user's own browser.
    UserForward,
    /// The host has no supported human browser path.
    Unavailable,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    #[serde(default)]
    pub owner_browser: BrowserAccess,
    #[serde(default)]
    pub reason: String,
    /// Host-provided private download to the user's device, not a VM desktop.
    #[serde(default)]
    pub secure_file_download: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Decision {
    pub owner_browser: BrowserAccess,
    pub wizard_available: bool,
    pub secure_file_download: bool,
    pub source: &'static str,
    pub reason: String,
}

#[derive(Serialize, Deserialize)]
struct Recorded {
    evidence: Evidence,
    host_binding: String,
}

fn binding(state: &Path) -> String {
    // An old wizard choice copied to a different host cannot establish browser
    // reachability there. These public identifiers bind a declaration only;
    // neither hostname nor OS is interpreted as a capability.
    let mut name = [0u8; 256];
    #[cfg(unix)]
    unsafe {
        libc::gethostname(name.as_mut_ptr().cast(), name.len());
    }
    format!(
        "{}:{}:{}",
        std::env::consts::OS,
        String::from_utf8_lossy(&name).trim_end_matches('\0'),
        state
            .canonicalize()
            .unwrap_or_else(|_| state.to_path_buf())
            .display()
    )
}

fn host_evidence() -> Option<Evidence> {
    std::env::var(HOST_CAPABILITIES_ENV).ok().map(|raw| {
        serde_json::from_str(&raw).unwrap_or_else(|_| Evidence {
            owner_browser: BrowserAccess::Unavailable,
            reason: "Host browser-capability evidence is invalid.".into(),
            secure_file_download: false,
        })
    })
}

fn from_evidence(evidence: Evidence, source: &'static str) -> Decision {
    let verified_declaration = !evidence.reason.trim().is_empty();
    Decision {
        owner_browser: evidence.owner_browser,
        // The read-only build has no wizard to offer.
        wizard_available: cfg!(feature = "write"),
        secure_file_download: verified_declaration && evidence.secure_file_download,
        source,
        reason: if verified_declaration {
            evidence.reason
        } else {
            "On a remote host or VM, the browser link may need a private connection. If it does not open, continue in chat; setup progress is saved.".into()
        },
    }
}

fn resolve(state: &Path, host: Option<Evidence>, host_binding: &str) -> Decision {
    let secure_download = host
        .as_ref()
        .is_some_and(|h| h.secure_file_download && !h.reason.trim().is_empty());
    if let Some(host) = host.filter(|host| host.owner_browser != BrowserAccess::Unknown) {
        // Keep reported reachability as advisory context, independent of choice.
        return from_evidence(host, "host");
    }
    if let Some(record) = std::fs::read(state.join("onboarding-access.json"))
        .ok()
        .and_then(|raw| serde_json::from_slice::<Recorded>(&raw).ok())
        .filter(|record| record.host_binding == host_binding)
    {
        let mut decision = from_evidence(record.evidence, "user_declaration");
        decision.secure_file_download |= secure_download;
        return decision;
    }
    let mut decision = from_evidence(Evidence::default(), "unknown");
    decision.secure_file_download = secure_download;
    decision
}

pub fn decision(state: &Path) -> Decision {
    resolve(state, host_evidence(), &binding(state))
}

/// Record only an explicit user statement about their own browser, never a
/// successful agent-side localhost request. Host evidence remains advisory.
pub fn record(state: &Path, evidence: Evidence) -> Result<Decision, String> {
    if evidence.reason.trim().is_empty() {
        return Err(
            "Record the user's browser-access evidence; do not infer it from this VM's browser."
                .into(),
        );
    }
    std::fs::create_dir_all(state).map_err(|e| e.to_string())?;
    let record = Recorded {
        evidence,
        host_binding: binding(state),
    };
    crate::perms::write_private(
        &state.join("onboarding-access.json"),
        &serde_json::to_vec_pretty(&record).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(decision(state))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reachability_is_advisory_on_local_remote_and_unknown_hosts() {
        let state = tempfile::tempdir().unwrap();
        let key = binding(state.path());
        assert_eq!(
            resolve(state.path(), None, &key).wizard_available,
            cfg!(feature = "write")
        );
        for access in [BrowserAccess::Local, BrowserAccess::UserForward] {
            let evidence = Evidence {
                owner_browser: access,
                reason: "User's own browser path confirmed".into(),
                secure_file_download: false,
            };
            assert_eq!(
                resolve(state.path(), Some(evidence.clone()), &key).wizard_available,
                cfg!(feature = "write")
            );
            let recorded = Recorded {
                evidence,
                host_binding: key.clone(),
            };
            std::fs::write(
                state.path().join("onboarding-access.json"),
                serde_json::to_vec(&recorded).unwrap(),
            )
            .unwrap();
            assert_eq!(
                resolve(state.path(), None, &key).wizard_available,
                cfg!(feature = "write")
            );
            assert_eq!(
                resolve(state.path(), None, "different host").wizard_available,
                cfg!(feature = "write")
            );
            let denied = Evidence {
                owner_browser: BrowserAccess::Unavailable,
                reason: "Managed VM: no supported user browser forward".into(),
                secure_file_download: true,
            };
            let decision = resolve(state.path(), Some(denied), &key);
            assert_eq!(decision.wizard_available, cfg!(feature = "write"));
            assert!(decision.secure_file_download);
            assert_eq!(decision.source, "host");
        }
        let unsupported_claim = Evidence {
            owner_browser: BrowserAccess::Local,
            ..Evidence::default()
        };
        assert_eq!(
            resolve(state.path(), Some(unsupported_claim), &key).wizard_available,
            cfg!(feature = "write")
        );
    }
}
