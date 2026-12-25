//! The settings a reviewed batch carries are embedded in its binding, checked against the
//! saved review, and adopted when that batch's own root is live.
use super::{BatchPreimage, McpError, Service, err};
use crate::settings_consent::{self as consent, Snapshot};
use alloy::primitives::{Address, B256};
use std::path::Path;

/// The snapshot compose recorded for `root`, for embedding in its binding.
/// `None` when the root carries no settings. A record that fails its seal or
/// belongs to another Safe or network refuses the binding.
pub(super) fn composed_settings(
    state: &Path,
    machine: &str,
    root: B256,
    safe: Address,
    chain_id: u64,
) -> Result<Option<Snapshot>, McpError> {
    consent::load_for_root(state, machine, root, safe, chain_id).map_err(|e| {
        err(format!(
            "{e}. The settings for this approval could not be checked; compose again before the owner reviews."
        ))
    })
}

/// The saved review's `settings_review` must be exactly the binding's: the
/// text the owner saw is the text sealed into the batch. A review that shows
/// no settings for a binding that carries some is refused too.
pub(super) fn validate_review(raw: Option<&str>, bound: Option<&Snapshot>) -> Result<(), String> {
    let shown: serde_json::Value = match raw {
        Some(raw) => serde_json::from_str(raw).map_err(|e| e.to_string())?,
        None => serde_json::Value::Null,
    };
    // The whole shown review (digest, entries and owner_text) must be the
    // bound snapshot's own, so the words the page renders are the sealed ones.
    match bound {
        None if shown.is_null() => Ok(()),
        Some(snapshot) if snapshot.verify_seal().is_ok() && shown == snapshot.review() => Ok(()),
        _ => Err("The settings shown in this review differ from the reviewed batch".into()),
    }
}

/// The saved review's settings `owner_text`, or `Null`.
pub(super) fn saved_owner_text(saved: &super::SavedArtifact) -> serde_json::Value {
    serde_json::from_str::<serde_json::Value>(&saved.body)
        .ok()
        .map(|body| body["settings_review"]["owner_text"].clone())
        .unwrap_or(serde_json::Value::Null)
}

/// `get_reviewed_batch_status`'s read-only `settings` field.
pub(super) fn status(state: &Path, bound: Option<&Snapshot>) -> serde_json::Value {
    match bound {
        None => serde_json::Value::Null,
        Some(s) => serde_json::json!({
            "digest": s.digest,
            "kinds": s.entries.iter().map(|e| e.kind).collect::<Vec<_>>(),
            "adoption_pending": consent::adoption_pending(state, s),
        }),
    }
}

impl Service {
    /// The `settings_review` of the binding a reviewed batch identity names:
    /// what the saved review must carry, even when an earlier identical
    /// binding was kept. `Null` when it carries none or is not the pointer.
    pub(crate) fn bound_settings_review(
        &self,
        machine: &str,
        reviewed_batch: &serde_json::Value,
    ) -> serde_json::Value {
        let Ok(bytes) = std::fs::read(super::binding_path(&self.settings().state_dir(), machine))
        else {
            return serde_json::Value::Null;
        };
        let Ok(b) = serde_json::from_slice::<super::Binding>(&bytes) else {
            return serde_json::Value::Null;
        };
        let wanted = reviewed_batch["safe_tx_hash"]
            .as_str()
            .and_then(|h| h.parse::<B256>().ok());
        match (
            b.settings,
            crate::onboard::batch_show::digest(&b.preimage).ok(),
        ) {
            (Some(s), Some(digest)) if Some(digest) == wanted => s.review(),
            _ => serde_json::Value::Null,
        }
    }

    /// The settings of the reviewed batch still waiting for the owner (the
    /// finalization pointer, not yet finalized), with its Safe transaction
    /// hash. Read-only.
    pub(crate) fn waiting_settings(&self, machine: &str) -> Option<(Snapshot, Option<B256>)> {
        let bytes =
            std::fs::read(super::binding_path(&self.settings().state_dir(), machine)).ok()?;
        let b: super::Binding = serde_json::from_slice(&bytes).ok()?;
        if b.finalized || b.kind != super::ReviewKind::Root {
            return None;
        }
        let digest = crate::onboard::batch_show::digest(&b.preimage).ok();
        b.settings.map(|s| (s, digest))
    }

    /// The settings `owner_text` of the saved review for `digest`, for the
    /// headless signing presentation. `Null` when it carries none.
    pub(crate) fn presented_settings(&self, machine: &str, digest: B256) -> serde_json::Value {
        std::fs::read(super::artifact_path(
            &self.settings().state_dir(),
            machine,
            digest,
        ))
        .ok()
        .and_then(|raw| serde_json::from_slice::<super::SavedArtifact>(&raw).ok())
        .map_or(serde_json::Value::Null, |saved| saved_owner_text(&saved))
    }

    /// What is active after an earlier approval (`ran`) went through instead of the one just signed,
    /// compared by Orbit itself from the two saved reviews: the exact calls, the setting lines and
    /// the settings themselves. `same` is `null` when one of them can't be read, or carries settings
    /// without their text, never a guess.
    pub(crate) fn setups_compared(
        &self,
        machine: Option<&str>,
        ran: B256,
        signed: B256,
    ) -> serde_json::Value {
        let state = self.settings().state_dir();
        let read = |digest: B256| -> Option<(super::Binding, Option<Vec<String>>)> {
            let machine = machine?;
            // A discarded review keeps its file in the discarded folder.
            let aside =
                super::discard::discarded_dir(&state, machine).join(format!("{digest:x}.json"));
            let bytes = std::fs::read(super::artifact_path(&state, machine, digest))
                .or_else(|_| std::fs::read(aside))
                .ok()?;
            let saved: super::SavedArtifact = serde_json::from_slice(&bytes).ok()?;
            if crate::onboard::batch_show::digest(&saved.binding.preimage).ok() != Some(digest) {
                return None;
            }
            let lines = match saved_owner_text(&saved) {
                serde_json::Value::Null if saved.binding.settings.is_some() => None,
                serde_json::Value::Null => Some(vec![]),
                text => serde_json::from_value(text)
                    .ok()
                    .map(|text| consent::owner_text_lines(&text)),
            };
            Some((saved.binding, lines))
        };
        let (active, new) = (read(ran), read(signed));
        let identity = active.as_ref().map(|(b, _)| {
            serde_json::json!({"safe": b.machine, "expected_safe": b.safe,
                "expected_chain_id": b.chain_id, "safe_tx_hash": ran})
        });
        let (Some((active, Some(active_lines))), Some((new, Some(new_lines)))) = (active, new)
        else {
            return serde_json::json!({"same": null, "active_review": identity,
                "owner_words": "Orbit couldn't compare the setup that is active now with the one you just signed."});
        };
        let only = |a: &[String], b: &[String]| -> Vec<String> {
            a.iter().filter(|l| !b.contains(l)).cloned().collect()
        };
        let same_calls = active.preimage.calls == new.preimage.calls;
        let bound = |b: &super::Binding| -> Vec<(consent::Kind, serde_json::Value)> {
            let entries = b.settings.iter().flat_map(|s| &s.entries);
            entries.map(|e| (e.kind, e.values.clone())).collect()
        };
        let same_settings = bound(&active) == bound(&new);
        let same = same_calls && same_settings && active_lines == new_lines;
        serde_json::json!({
            "same": same,
            "active_review": identity,
            "active_now": active_lines,
            "only_in_active": only(&active_lines, &new_lines),
            "only_in_just_signed": only(&new_lines, &active_lines),
            "permissions_differ": active.root != new.root,
            "calls_differ": !same_calls,
            "settings_differ": !same_settings,
            "owner_words": if same {
                "The setup that is active now is the same as the one you just signed."
            } else {
                "The setup that is active now differs from the one you just signed."
            },
        })
    }

    /// Adopt a finalized binding's settings into the drafts. Runs on every
    /// finalize of a live root (repairing an interrupted one) and audits each
    /// entry the live library could not prove.
    pub(super) fn adopt_bound_settings(
        &self,
        machine: &str,
        b: &super::Binding,
        lib: &crate::instructions::InstructionLibrary,
    ) -> Vec<consent::AdoptionRow> {
        let preimage: &BatchPreimage = &b.preimage;
        let ctx = consent::AdoptContext {
            how: consent::How::SignedBatch,
            safe_tx_hash: crate::onboard::batch_show::digest(preimage).ok(),
            root: lib.root(),
            at: chrono::Utc::now().timestamp(),
        };
        let rows = consent::adopt_all(
            &self.settings().state_dir(),
            b.settings.as_ref(),
            lib,
            b.safe,
            b.chain_id,
            &ctx,
        );
        self.audit_unadopted_settings("finalize_settings_adoption", machine, &rows, ctx.root);
        rows
    }
}

#[cfg(test)]
#[path = "settings_adoption_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "settings_finalize_tests.rs"]
pub(super) mod finalize_tests;
