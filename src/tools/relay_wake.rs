//! Orbit's side of the signature return at the tool boundary: the relay
//! setup for this install's curator key, and the wake-time collect. Every
//! tool call is a wake; the collect runs detached and never holds a call up.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use std::path::Path;

use rmcp::model::ErrorCode;

use super::Service;
use super::write_tools::{SubmitMandateSignatureArgs, mandate_reference_parts};
use crate::packages::catalog::FEED_CURATOR;
use crate::relay::client::Receipt;
use crate::relay::returns::{self, Setup};
use crate::relay::transport::RelayHttp;

/// The page's receipt when no signature that came back for a mandate show
/// activated it. The agent's next look at the proposal says why.
pub(super) const MANDATE_REFUSED: &str = "mandate_not_activated";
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
        let service = self.clone();
        tokio::spawn(async move {
            let _ =
                tokio::time::timeout(WAKE_BUDGET, returns::collect(&setup, &state_dir, now)).await;
            service.apply_returned(&setup, &state_dir).await;
        });
    }

    /// Apply what came back for steps that are safe to apply without the
    /// agent: a mandate proposal's signature runs the same activation the
    /// owner page's approve runs. Every other signed step stays with the
    /// agent's next confirm, which checks the kept answer as a paste.
    pub(super) async fn apply_returned(&self, setup: &Setup<RelayHttp>, state_dir: &Path) {
        let Ok(refs) = returns::waiting(state_dir, "proposal:") else {
            return;
        };
        for reference in refs {
            let receipt = self.apply_mandate_return(state_dir, &reference).await;
            if let Some(receipt) = receipt {
                let _ = tokio::time::timeout(
                    INLINE_BUDGET,
                    returns::settle(setup, state_dir, &reference, &receipt, unix_now()),
                )
                .await;
            }
        }
    }

    /// Check the kept answers for one mandate show, oldest first. The
    /// receipt to send, or `None` to keep the answer for a later wake (the
    /// store could not be read now).
    pub(super) async fn apply_mandate_return(
        &self,
        state_dir: &Path,
        reference: &str,
    ) -> Option<Receipt> {
        let (_, presentation_id) = mandate_reference_parts(reference)?;
        loop {
            let back = returns::returned(state_dir, reference).ok()??;
            let args = SubmitMandateSignatureArgs {
                presentation_id: presentation_id.to_string(),
                signature: back.signature.clone(),
                signer_address: back.signer_address.clone(),
            };
            match self.mandate_signature_answer(&args, false).await {
                Ok(_) => return Some(Receipt::Received),
                Err(e) if e.code != ErrorCode::INVALID_PARAMS => return None,
                // A read or store that failed now says nothing about the
                // signature: keep the answer for the next wake.
                Err(e) if is_transient_refusal(&e.message) => return None,
                Err(_) => {
                    let _ = returns::drop_answer(state_dir, reference, back.seq);
                    if !matches!(returns::returned(state_dir, reference), Ok(Some(_))) {
                        return Some(Receipt::Refused(MANDATE_REFUSED.to_string()));
                    }
                }
            }
        }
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

/// Activation refusals that come from a read or a write failing at this
/// moment (an RPC blip, a busy store), not from the signature or the
/// document: the same answer can still activate at a later wake.
const TRANSIENT_REFUSALS: &[&str] = &[
    "owners_unreadable",
    "pending_state_unavailable",
    "activation_recovery_required",
    "confirmation_unreadable",
];

/// Whether an activation refusal is one to retry, not one to drop the
/// owner's answer for. The activation flow words its refusals as JSON with
/// an `error` code; plain-text refusals (a stale, consumed or changed show,
/// a wrong subject) are final.
fn is_transient_refusal(message: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(message) else {
        return false;
    };
    if v["retryable"] == serde_json::Value::Bool(true) {
        return true;
    }
    let code = v["error"].as_str().unwrap_or_default();
    TRANSIENT_REFUSALS.contains(&code) || code.starts_with("provider:")
}

#[cfg(test)]
mod tests {
    use super::super::write_tools::{mandate_reference, mandate_return_expiry};
    use super::*;

    #[test]
    fn a_mandate_reference_names_the_proposal_and_the_show() {
        let r = mandate_reference("p-1", "s-2");
        assert_eq!(r, "proposal:p-1/s-2");
        assert_eq!(mandate_reference_parts(&r), Some(("p-1", "s-2")));
        assert_eq!(mandate_reference_parts("chat:x/y"), None);
        assert_eq!(mandate_reference_parts("proposal:nope"), None);
    }

    #[test]
    fn a_failed_read_keeps_the_answer_and_a_bad_signature_drops_it() {
        for kept in [
            r#"{"approved":false,"error":"owners_unreadable","retryable":true}"#,
            r#"{"approved":false,"error":"provider: connection reset"}"#,
            r#"{"approved":false,"error":"pending_state_unavailable"}"#,
            r#"{"approved":false,"error":"activation_recovery_required","explanation":"x"}"#,
            r#"{"approved":false,"error":"confirmation_unreadable"}"#,
        ] {
            assert!(is_transient_refusal(kept), "{kept}");
        }
        for dropped in [
            r#"{"approved":false,"error":"owner_signature_invalid"}"#,
            r#"{"approved":false,"error":"connections_changed"}"#,
            r#"{"approved":false,"error":"activation_refused"}"#,
            "the document changed since presentation `s-1` was shown",
            "presentation `s-1` was already used",
            "",
        ] {
            assert!(!is_transient_refusal(dropped), "{dropped}");
        }
    }

    #[test]
    fn a_mandate_return_never_outlives_the_relay_limit() {
        let now = 1_800_000_000;
        let max = crate::relay::client::MAX_LIFETIME_S;
        assert!(mandate_return_expiry(now) <= now + max);
        assert!(mandate_return_expiry(now) > now);
    }
}
