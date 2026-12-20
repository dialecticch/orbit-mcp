//! The owner handoff of a reviewed permission update that waits for the owner.
//!
//! The batch is the exact one compose_root reviewed and saved: its Safe app
//! link and its file, checked against the saved review first. Nothing is
//! rebuilt, and an unreadable or mismatched review shows nothing.

use super::{
    Binding, ReviewKind, ReviewedBatchStatusArgs, SavedArtifact, artifact_path, binding_path,
    owner_sentence_for, review_exists_data, validate_saved_artifact,
};
use crate::tools::Service;

impl Service {
    /// The waiting update for `machine`: `state`, `reviewed_batch`,
    /// `primary_action` and `tx_builder_json`, or `None` when there is no
    /// saved, matching root-update review. Only call it once
    /// `root_update_pending` says an update waits.
    pub(crate) fn pending_root_update_handoff(&self, machine: &str) -> Option<serde_json::Value> {
        let cfg = self.machine_cfg(machine).ok()?;
        let state = self.settings().state_dir();
        let binding: Binding =
            serde_json::from_slice(&std::fs::read(binding_path(&state, machine)).ok()?).ok()?;
        if binding.previous.is_none() || binding.kind != ReviewKind::Root {
            return None;
        }
        let digest = crate::onboard::batch_show::digest(&binding.preimage).ok()?;
        let id = ReviewedBatchStatusArgs {
            safe: machine.to_string(),
            expected_safe: cfg.safe,
            expected_chain_id: crate::chain::chain_id_for(&cfg.chain)?,
            safe_tx_hash: digest,
        };
        let saved: SavedArtifact =
            serde_json::from_slice(&std::fs::read(artifact_path(&state, machine, digest)).ok()?)
                .ok()?;
        validate_saved_artifact(&saved, &id).ok()?;
        let data = review_exists_data(&saved, &id);
        if data["tx_builder_json"].is_null() {
            return None;
        }
        let mut handoff = serde_json::json!({
            "state": "waiting",
            "reviewed_batch": data["reviewed_batch"],
            "primary_action": data["primary_action"],
            "tx_builder_json": data["tx_builder_json"],
        });
        // What the update does, in the sentence Orbit composed for this batch when it was
        // prepared (#367). Absent when there is none.
        if let Some(sentence) = owner_sentence_for(&state, machine, digest) {
            handoff["owner_sentence"] = serde_json::json!(sentence);
        }
        Some(handoff)
    }
}

#[cfg(test)]
#[path = "root_update_handoff_tests.rs"]
mod tests;
