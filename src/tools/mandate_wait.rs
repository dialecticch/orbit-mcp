//! The wizard rail and `get_onboarding_status` ask for the mandate signature only while a
//! proposal exists, and ask for limits when the run cannot draft the proposal itself.
use super::Service;

impl Service {
    /// Whether a global mandate proposal is pending; `None` when the list
    /// could not be read.
    fn global_proposal_pending(&self) -> Option<bool> {
        self.pipeline()
            .indexer
            .lock()
            .unwrap()
            .list_proposals(chrono::Utc::now().timestamp())
            .map(|list| {
                list.iter()
                    .any(|p| p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY)
            })
            .ok()
    }

    /// Whether the owner must answer the limits questions before a
    /// mandate can be drafted for `chain`'s setup: no signed mandate exists to
    /// revise, and the recorded quick-setup answers do not cover the preset
    /// and amount (the same test `generate_mandate_from_recorded` refuses on
    /// with `never_asked`). When they are covered, the run drafts it itself.
    pub(crate) fn limits_answers_missing(&self, chain: &str) -> bool {
        if self.pipeline().mandates.active_global().is_some() {
            return false;
        }
        let inputs = self
            .quick_setup_store()
            .get(
                chain,
                crate::onboard::quick_setup::QuickSetupState::CollectInputs,
            )
            .ok()
            .flatten()
            .and_then(|r| r.inputs);
        !inputs.is_some_and(|i| i.preset.is_some() && i.balance_anchor.is_some())
    }

    /// The mandate step waits on an owner only while there is a pending global proposal to sign;
    /// otherwise it reads as not done yet. An unreadable proposal list leaves the verdict as it was.
    /// When the run cannot draft it ([`Self::limits_answers_missing`]) the step keeps waiting on the limits form.
    pub(crate) fn mandate_wait_needs_a_proposal(
        &self,
        chain: &str,
        verdicts: &mut [(
            crate::onboard::quick_setup::QuickSetupState,
            crate::onboard::quick_setup::StepVerdict,
        )],
    ) {
        let pending = self.global_proposal_pending();
        let unanswered =
            (pending == Some(false) && self.limits_answers_missing(chain)).then(|| {
                let machine = self
                    .configured_safe_for_chain(chain)
                    .unwrap_or_else(|| crate::onboard::corridor::machine_name(chain));
                crate::onboard::optional_packages::limits_not_answered_next(&machine)
            });
        crate::onboard::quick_setup::mandate_wait_without_proposal(verdicts, pending, unanswered);
    }

    /// `batch_prerequisites.mandate`: the typed facts the owner page
    /// routes the limits step on, from the same producers as the status's
    /// mandate stages (`setup_limits_owed`, the governing mandate and the
    /// proposal list) and the rail (`limits_answers_missing`).
    pub(crate) fn setup_mandate_route(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> serde_json::Value {
        let required = self.setup_limits_owed(machine, cfg);
        let pipeline = self.pipeline();
        let active = crate::governance::mandate_active(&pipeline, machine).is_true();
        // One read of the list, matched as the status's `mandate_drafted` is:
        // a global proposal or one under this Safe's own name.
        let pending_proposal = pipeline
            .indexer
            .lock()
            .unwrap()
            .list_proposals(chrono::Utc::now().timestamp())
            .ok()
            .map(|ps| {
                ps.iter().any(|p| {
                    p.machine == machine
                        || p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY
                })
            });
        let drafted = pending_proposal.map(|p| active || p);
        let answers_needed =
            drafted.map(|d| required && !d && !active && self.limits_answers_missing(&cfg.chain));
        // Signed limits are active and don't name this Safe, so a carry-over draft is owed;
        // the same fact `add_chain.mandate.uncovered` reports before the Safe exists.
        let uncovered = !active
            && pipeline.mandates.active_global().is_some_and(|signed| {
                !signed
                    .mandate
                    .safes
                    .iter()
                    .any(|s| crate::onboard::add_chain::same_safe(s, machine))
            });
        serde_json::json!({
            "required": required,
            "drafted": drafted,
            "pending_proposal": pending_proposal,
            "answers_needed": answers_needed,
            "uncovered": uncovered,
        })
    }
}

#[cfg(test)]
#[path = "limits_route_tests.rs"]
mod limits_route_tests;

#[cfg(test)]
#[path = "transfer_limits_tests.rs"]
mod transfer_limits_tests;
