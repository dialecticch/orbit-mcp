//! Orbit's side of the signature return at the tool boundary: the relay
//! setup for this install's curator key, and the wake-time collect. Every
//! tool call is a wake; the collect runs detached and never holds a call up.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::Service;
use crate::packages::catalog::FEED_CURATOR;
use crate::relay::returns::{self, Setup};
use crate::relay::transport::RelayHttp;

/// At most one background collect per this many seconds.
const WAKE_EVERY_SECS: u64 = 30;
/// A background collect gives up after this long; the next wake retries.
const WAKE_BUDGET: Duration = Duration::from_secs(10);
/// Opening a mailbox while a link is built: past this the link goes out
/// without `&r=` and the owner pastes.
pub(super) const ATTACH_BUDGET: Duration = Duration::from_secs(5);
/// Collecting inline when the agent says the owner answered on the page.
pub(super) const INLINE_BUDGET: Duration = Duration::from_secs(8);

pub(super) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Service {
    /// The relay setup for the curator key held now, or `None` (paste only).
    /// Built once per key; a changed key builds a new one.
    pub(super) fn relay_setup(&self) -> Option<Arc<Setup<RelayHttp>>> {
        let cred = self.inner.credentials.curator_credential(FEED_CURATOR);
        let fp = crate::relay::orbit::key_fingerprint(cred.as_ref());
        let mut slot = self.inner.relay.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((held, setup)) = slot.as_ref()
            && *held == fp
        {
            return setup.clone();
        }
        let setup = crate::relay::orbit::live_setup(cred.as_ref()).map(Arc::new);
        *slot = Some((fp, setup.clone()));
        setup
    }

    /// One wake: when a return is open and the last collect is old enough,
    /// collect in the background. Answers are kept in the store until the
    /// agent's next confirm checks them exactly as a paste.
    pub(super) fn relay_wake(&self) {
        let state_dir = self.settings().state_dir();
        let now = unix_now();
        let last = self.inner.relay_wake_at.load(Ordering::Relaxed);
        if now < last.saturating_add(WAKE_EVERY_SECS) {
            return;
        }
        if self
            .inner
            .relay_wake_at
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        if !returns::any_open(&state_dir) {
            return;
        }
        let Some(setup) = self.relay_setup() else {
            return;
        };
        tokio::spawn(async move {
            let _ =
                tokio::time::timeout(WAKE_BUDGET, returns::collect(&setup, &state_dir, now)).await;
        });
    }

    /// Collect now, within a short budget (the owner said they answered on
    /// the page). Errors and timeouts leave the store as it was.
    pub(super) async fn relay_collect_now(&self) {
        let state_dir = self.settings().state_dir();
        if !returns::any_open(&state_dir) {
            return;
        }
        let Some(setup) = self.relay_setup() else {
            return;
        };
        let _ = tokio::time::timeout(
            INLINE_BUDGET,
            returns::collect(&setup, &state_dir, unix_now()),
        )
        .await;
    }
}
