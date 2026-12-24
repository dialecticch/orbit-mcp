//! The reviewed root update of a Safe whose first setup finished with no permissions. Its
//! binding is an ordinary root update whose previous root is zero (no previous rootfile or
//! bytes); finalize_root_update proves it like any update and adopts the signed settings.
//!
//! The read side both builds share is `crate::onboard::zero_root_update`.

use super::{Binding, PreviousRoot, binding_path};
use crate::tools::Service;
use alloy::primitives::B256;
use rmcp::ErrorData as McpError;

impl PreviousRoot {
    /// The previous root of an update from no permissions.
    pub(super) fn none_yet() -> Self {
        Self {
            source: String::new(),
            root: B256::ZERO,
            file_hash: B256::ZERO,
        }
    }
    pub(super) fn is_zero(&self) -> bool {
        self.root == B256::ZERO
    }
    /// A zero previous root is valid only in its exact empty form, so a
    /// previous root that was cleared can never pass as one.
    pub(super) fn well_formed(&self) -> bool {
        !self.is_zero() || (self.source.is_empty() && self.file_hash == B256::ZERO)
    }
    /// The rootfile the config must still name before activation. An update
    /// from zero has none: the config names no rootfile.
    pub(super) fn configured_source(&self) -> Option<&str> {
        (!self.is_zero()).then_some(self.source.as_str())
    }
}

/// The previous root to bind for a composition on a Safe with no rootfile.
/// `from_zero`: compose_root found setup complete with no permissions. The
/// Orbit must hold no active permissions for it either.
pub(super) fn previous_without_rootfile(
    svc: &Service,
    machine: &str,
    from_zero: bool,
) -> Result<Option<PreviousRoot>, McpError> {
    if !from_zero {
        return Ok(None);
    }
    let loaded = svc.library_map(machine)?.get(machine).map(|l| l.root());
    if loaded.is_some_and(|r| r != B256::ZERO) {
        return Err(McpError::invalid_params(
            "The permissions loaded in this Orbit changed while the update was being prepared. Prepare it again.",
            Some(serde_json::json!({"code": "loaded_root_changed"})),
        ));
    }
    Ok(Some(PreviousRoot::none_yet()))
}

/// A first-setup batch never replaces a waiting update from zero: the update
/// is what the owner was handed, and setup already ran.
pub(super) fn refuse_setup_over_update(existing: &Binding, new: &Binding) -> Result<(), McpError> {
    let waiting_update = !existing.finalized
        && existing
            .previous
            .as_ref()
            .is_some_and(PreviousRoot::is_zero);
    if waiting_update && new.previous.is_none() {
        return Err(update_waiting_refusal(&existing.machine));
    }
    Ok(())
}

fn update_waiting_refusal(machine: &str) -> McpError {
    McpError::invalid_params(
        "A permission update is already prepared for this Safe, and its setup already ran. Hand the owner that update (compose_root's reviewed_batch); when they say it is executed, finalize_root_update. No setup batch is needed. Nothing was generated.",
        Some(serde_json::json!({
            "code": "root_update_waiting",
            "next_action": {"tool": "finalize_root_update", "args": {"safe": machine},
                "when": "after the owner executes the reviewed update"},
        })),
    )
}

impl Service {
    /// compose_root's question: is a root composed now over `live_root` a
    /// permission update from no permissions (THIS Safe's setup complete)
    /// rather than a first setup? Unreadable setup records refuse. The module
    /// must also read as enabled on the Safe right now: a failed or negative
    /// read is the onboarding path, which plans the enable (fail closed).
    pub(crate) async fn composes_update_from_zero(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        live_root: B256,
    ) -> Result<bool, McpError> {
        let from_zero = crate::onboard::zero_root_update::update_from_zero(
            &self.settings().state_dir(),
            &cfg.chain,
            machine,
            cfg.safe,
            live_root == B256::ZERO,
            cfg.rootfile.is_some(),
        )
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        if !from_zero {
            return Ok(false);
        }
        let providers = self.providers();
        let Ok(provider) = providers.get(&cfg.chain) else {
            return Ok(false);
        };
        Ok(crate::chain::module::ISafe::new(cfg.safe, &provider)
            .isModuleEnabled(cfg.module)
            .call()
            .await
            .is_ok_and(|enabled| enabled))
    }

    /// compose_root's reviewed update from zero waits for the owner (or ran
    /// and is not activated yet). Local files only. A binding that exists
    /// but cannot be read counts as waiting, as `initial_binding_present`
    /// counts it as bound: the gates that ask fail closed.
    pub(crate) fn zero_root_update_pending(&self, machine: &str) -> bool {
        self.zero_root_update_state(machine) != Some(false)
    }

    /// For what a status says, only a binding that parses as a waiting update from zero
    /// counts. An unreadable one is not evidence that setup is complete.
    pub(crate) fn zero_root_update_known_pending(&self, machine: &str) -> bool {
        self.zero_root_update_state(machine) == Some(true)
    }

    /// get_onboarding_status's `(first_setup_done, root_update_applies)`: a known waiting
    /// update from zero counts as setup done with an update that applies.
    pub(crate) fn status_update_view(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        live_root: Option<B256>,
    ) -> (bool, bool) {
        let from_zero = self.zero_root_update_known_pending(machine);
        (
            self.first_setup_complete(machine, cfg) || from_zero,
            live_root.is_some_and(|r| r != B256::ZERO) || from_zero,
        )
    }

    /// Whether the permissions the bound update brings are the live ones. A finalized update counts
    /// too: it ran, even when its rootfile isn't loaded any more.
    pub(crate) fn bound_update_is_live(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        live_root: Option<B256>,
    ) -> bool {
        std::fs::read(binding_path(&self.settings().state_dir(), machine))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Binding>(&bytes).ok())
            .is_some_and(|b| {
                b.previous.is_some()
                    && b.kind.is_root()
                    && b.safe == cfg.safe
                    && b.module == cfg.module
                    && live_root == Some(b.root)
            })
    }

    /// `Some(waiting)` from a readable binding (or none), `None` when a
    /// binding exists but cannot be read.
    fn zero_root_update_state(&self, machine: &str) -> Option<bool> {
        match std::fs::read(binding_path(&self.settings().state_dir(), machine)) {
            Ok(bytes) => match serde_json::from_slice::<Binding>(&bytes) {
                Ok(_) => Some(
                    crate::onboard::zero_root_update::is_update_from_zero(&bytes)
                        && self.root_update_pending(machine),
                ),
                Err(_) => None,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(false),
            Err(_) => None,
        }
    }

    /// generate_onboarding_batch on a Safe whose update from zero waits:
    /// refused before anything is planned, simulated or bound.
    pub(crate) fn refuse_setup_batch_while_update_waits(
        &self,
        machine: &str,
    ) -> Result<(), McpError> {
        if self.zero_root_update_pending(machine) {
            return Err(update_waiting_refusal(machine));
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "zero_root_update_tests.rs"]
mod tests;
