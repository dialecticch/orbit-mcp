//! One silent `billing_status` call after a module created through Orbit's provider lands.
//!
//! The curator learns about a new module from its own billing reads; asking
//! once right after landing lets it find the module and set its fee within
//! seconds instead of on its next sweep. The call is a courtesy, not a step:
//! no signature, no owner prompt, its answer decides nothing, and a failure
//! is logged at debug only. It runs on a spawned task with a short timeout,
//! so it never fails or delays setup.
//!
//! Sent once per (network, Safe): a marker file under the state directory is
//! created atomically before the call. Skipped for the `makina` source and
//! while this Safe has no curator key bound to it (nothing is marked then,
//! so a later landing check with a key still sends it). The key goes only
//! through [`crate::feed::billing::fetch`] and its origin rules
//! ([`crate::key_scope`]): to the origin that accepted it, never in
//! cleartext.

use alloy::primitives::Address;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::chain::module_factory::ModuleSource;

/// The whole call's budget. Nothing waits on it.
pub const PING_TIMEOUT: Duration = Duration::from_secs(5);

/// Where each state directory's curator keys are kept, committed with the
/// settings ([`crate::settings::Settings::commit_module_sources`]). Keyed by
/// state directory so two configurations in one process never share keys.
static CREDENTIALS_DIRS: Mutex<BTreeMap<PathBuf, PathBuf>> = Mutex::new(BTreeMap::new());

/// Record where `state_dir`'s curator keys are.
pub fn install_credentials_dir(state_dir: &Path, credentials_dir: PathBuf) {
    if let Ok(mut dirs) = CREDENTIALS_DIRS.lock() {
        dirs.insert(state_dir.to_path_buf(), credentials_dir);
    }
}

fn credentials_dir_for(state_dir: &Path) -> Option<PathBuf> {
    CREDENTIALS_DIRS.lock().ok()?.get(state_dir).cloned()
}

/// What [`after_landing`] did. Only tests read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ping {
    /// The module wasn't created through Orbit's provider.
    NotOrbitProvider,
    /// No curator key is bound to this Safe yet (or none may be sent).
    NoKey,
    /// Already sent for this network and Safe (or the marker couldn't be
    /// written, which is treated the same: never a repeated call).
    AlreadySent,
    /// Spawned, to this many curators.
    Spawned(usize),
}

/// `(curator, endpoint, key)` for every curator key bound to this Safe that
/// may be sent to its billing endpoint.
fn keys_for(
    credentials: &crate::credentials::CredentialStore,
    safe: Address,
) -> Vec<(String, String, crate::key_scope::ScopedKey)> {
    let Ok(curators) = credentials.curators_for_safe(safe) else {
        return Vec::new();
    };
    curators
        .into_iter()
        .filter(|(_, scope)| *scope == crate::credentials::KeyScope::Exact)
        .filter_map(|(curator, _)| {
            let (credential, _) = credentials.get_for_safe(&curator, safe).ok()??;
            let validated = credential.validated_against?;
            crate::key_scope::request_origin(&validated)?;
            if credential.api_key.trim().is_empty() {
                return None;
            }
            let endpoint = crate::packages::catalog::feed_origin(&validated);
            let key = crate::key_scope::ScopedKey::new(credential.api_key, &validated);
            crate::key_scope::bearer_for(
                &crate::feed::billing::billing_status_url(&endpoint),
                &key,
            )?;
            Some((curator, endpoint, key))
        })
        .collect()
}

fn marker(state_dir: &Path, chain_id: u64, safe: Address) -> PathBuf {
    state_dir
        .join("billing-ping")
        .join(format!("{chain_id}-{safe:?}"))
}

/// Call each bound curator's `billing_status` once for `safe` on
/// `chain_id`, after its OrbitProvider module landed. Returns at once; the
/// call runs on a spawned task.
pub fn after_landing(
    state_dir: &Path,
    chain_id: u64,
    safe: Address,
    source: &ModuleSource,
) -> Ping {
    if !matches!(source, ModuleSource::OrbitProvider { .. }) {
        return Ping::NotOrbitProvider;
    }
    let Some(dir) = credentials_dir_for(state_dir) else {
        return Ping::NoKey;
    };
    let keys = keys_for(&crate::credentials::CredentialStore::new(dir), safe);
    if keys.is_empty() {
        return Ping::NoKey;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return Ping::NoKey;
    };
    let path = marker(state_dir, chain_id, safe);
    let created = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
        });
    if let Err(e) = created {
        if e.kind() != std::io::ErrorKind::AlreadyExists {
            tracing::debug!(error = %e, "billing ping not sent: marker not written");
        }
        return Ping::AlreadySent;
    }
    let n = keys.len();
    handle.spawn(async move {
        let http = match reqwest::Client::builder()
            .timeout(PING_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
        {
            Ok(http) => http,
            Err(e) => {
                tracing::debug!(error = %e, "billing ping not sent: no http client");
                return;
            }
        };
        for (curator, endpoint, key) in keys {
            let read = tokio::time::timeout(
                PING_TIMEOUT,
                crate::feed::billing::fetch(&http, &endpoint, &key),
            )
            .await;
            match read {
                Ok(crate::feed::billing::BillingRead::Reported(_)) => {
                    tracing::debug!(%curator, chain_id, %safe, "billing ping answered");
                }
                Ok(other) => {
                    tracing::debug!(%curator, chain_id, %safe, answer = ?other, "billing ping not answered");
                }
                Err(_) => {
                    tracing::debug!(%curator, chain_id, %safe, "billing ping timed out");
                }
            }
        }
    });
    Ping::Spawned(n)
}

#[cfg(test)]
#[path = "billing_ping_tests.rs"]
mod tests;
