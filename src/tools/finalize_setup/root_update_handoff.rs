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
        // A finalized update is done: nothing waits (item 100).
        if binding.previous.is_none() || binding.kind != ReviewKind::Root || binding.finalized {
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

    /// The waiting update as the status shows it (item 100): its handoff while it can still run;
    /// once the Safe's nonce has moved past the batch it can never run, so neither its card nor
    /// its file is shown, only that it can't run. A nonce that can't be read keeps the handoff.
    ///
    /// `root_read`: this status read the module's live root and whether the batch ran. Without
    /// it a moved nonce can't tell "never ran" from "ran" (Security F4), so the handoff stands.
    pub(crate) async fn pending_root_update_card(
        &self,
        machine: &str,
        root_read: bool,
    ) -> Option<serde_json::Value> {
        let handoff = self.pending_root_update_handoff(machine)?;
        let state = self.settings().state_dir();
        let binding: Binding =
            serde_json::from_slice(&std::fs::read(binding_path(&state, machine)).ok()?).ok()?;
        if !root_read {
            // A withdrawal is Orbit's own record and needs no chain read.
            let digest = crate::onboard::batch_show::digest(&binding.preimage).ok()?;
            let withdrawn = super::withdraw::is_withdrawn(&state, machine, digest);
            return Some(card_for(handoff, None, binding.preimage.nonce, withdrawn));
        }
        let live = match self.providers().get(&binding.chain) {
            Ok(p) => super::FinalizationSafe::new(binding.preimage.safe, &p)
                .nonce()
                .call()
                .await
                .ok()
                .and_then(|n| u64::try_from(n).ok()),
            Err(_) => None,
        };
        let digest = crate::onboard::batch_show::digest(&binding.preimage).ok()?;
        let withdrawn = super::withdraw::is_withdrawn(&state, machine, digest);
        Some(card_for(handoff, live, binding.preimage.nonce, withdrawn))
    }
}

/// The owner's sentence for an update that can't run any more.
pub(crate) const UPDATE_CANNOT_RUN: &str = "The permission update prepared earlier can't run any more: your wallet has approved another transaction since. Nothing was changed. Ask your agent to prepare it again if you still want it.";
/// The agent's instruction for it.
pub(crate) const UPDATE_CANNOT_RUN_NEXT: &str = "The permission update prepared earlier can't run any more: the Safe's nonce has moved past it. Don't give its file to the owner. If the owner still wants the change, prepare it again.";

/// [`Service::pending_root_update_card`]'s decision: past the batch's nonce, `cannot_run` with no
/// file and no link; `withdrawn` likewise for an update withdrawn since; otherwise the handoff
/// as it is.
pub(crate) fn card_for(
    handoff: serde_json::Value,
    live_nonce: Option<u64>,
    batch_nonce: u64,
    withdrawn: bool,
) -> serde_json::Value {
    match live_nonce {
        Some(n) if n > batch_nonce => serde_json::json!({
            "state": "cannot_run",
            "reviewed_batch": handoff["reviewed_batch"],
            "tell_the_user": UPDATE_CANNOT_RUN,
            "next": UPDATE_CANNOT_RUN_NEXT,
        }),
        _ if withdrawn => serde_json::json!({
            "state": "withdrawn",
            "reviewed_batch": handoff["reviewed_batch"],
            "tell_the_user": super::withdraw::UPDATE_WITHDRAWN,
            "next": super::withdraw::UPDATE_WITHDRAWN_NEXT,
        }),
        _ => handoff,
    }
}

#[cfg(test)]
#[path = "root_update_handoff_tests.rs"]
pub(super) mod tests;
