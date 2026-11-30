//! Limits that name a Safe must be signed before that Safe's setup batch is prepared.
//!
//! Under an active G1 document, a Safe the document does not name gets no setup batch;
//! a first setup with no G1 document is unaffected.

use rmcp::ErrorData as McpError;

use super::Service;

/// The typed code agents branch on.
pub(crate) const CODE: &str = "limits_cover_new_safe_first";

impl Service {
    /// Refuses preparing or sending `machine`'s setup batch while an active
    /// G1 document does not name it.
    pub(crate) fn refuse_setup_before_limits_cover(&self, machine: &str) -> Result<(), McpError> {
        let Some(active) = self.pipeline().mandates.active_global() else {
            return Ok(());
        };
        // Exact match on the canonical view.
        if crate::policy::g1_runtime::names_safe(&active, machine) {
            return Ok(());
        }
        // The single waiting limits draft that adds this Safe and keeps every signed rule,
        // so the page signs exactly that one; `None` when there is no such draft.
        let ready = self.carry_over_waiting_for(machine);
        Err(McpError::invalid_params(
            "Your signed limits don't include this wallet yet, so its setup wasn't prepared. \
             Nothing was sent. Sign limits that include the new wallet first, then set it up.",
            Some(serde_json::json!({
                "code": CODE,
                "safe": machine,
                "limits_proposal_id": ready,
                "limits_ready": ready.is_some(),
                "next": format!(
                    "Draft the limits update that adds `{machine}` to the signed limits, every \
                     other signed value carried over: run_quick_setup for this wallet's network, \
                     or propose_global_mandate {{carry_over:true}}. The owner signs it on the \
                     owner page or from chat; then prepare this setup again."
                ),
            })),
        ))
    }
}

impl Service {
    /// The id of the single pending limits draft that names `machine` and only adds Safes,
    /// keeping every signed rule; `None` otherwise.
    pub(crate) fn carry_over_waiting_for(&self, machine: &str) -> Option<String> {
        let pending = self.pending_limits_proposals().ok()?;
        let [proposal] = pending.as_slice() else {
            return None;
        };
        let doc = crate::policy::global::parse_global(&proposal.mandate_toml).ok()?;
        if !doc.mandate.safes.iter().any(|s| s == machine) {
            return None;
        }
        self.pipeline().mandates.active_global()?;
        self.limits_head(proposal, &doc).ok()?;
        Some(proposal.id.clone())
    }
}

#[cfg(test)]
#[path = "limits_cover_first_tests.rs"]
mod tests;
