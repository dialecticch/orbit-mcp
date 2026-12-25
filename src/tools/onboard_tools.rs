//! Onboarding tools: status, configure_safe, corridor batch, surface, inputs.
//!
//! Beside the tool Service because the gatherer, indexer, packages and credentials are what the
//! stages read.

// Needed only by this file's own `#[cfg(test)]` submodules (via `use super::*`), which the
// unused-import lint does not see through for an anonymous trait import; some of those call sites
// are `write`-only, so it is unused in the read-only build.
#[allow(unused_imports)]
use crate::chain::ProvidersExt as _;
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};

use alloy::primitives::Address;

use super::{
    BillingStatusArgs, ConfigureSafeArgs, ConfirmSubscriptionArgs, GenerateOnboardingBatchArgs,
    OnboardingStatusArgs, PrepareWatchdogArgs, PresentSubscriptionQuoteArgs,
    RecordOnboardingSurfaceArgs, RecordQuickSetupInputsArgs, RecordRpcProfileArgs,
    RecordWorkingKitStepArgs, Service, json_pretty,
};
use crate::settings::Settings;

fn rpc_setup_context(
    settings: &Settings,
    chain: &str,
    scope: Option<&crate::onboard::setup_scope::Scope>,
) -> Result<Option<serde_json::Value>, McpError> {
    let Some(scope) = scope.filter(|s| s.source_safe.is_some()) else {
        return Ok(None);
    };
    let args = crate::onboard::add_chain_context::Args {
        source_safe: scope.source_safe.clone().unwrap(),
        expected_source_safe: scope
            .expected_source_safe
            .ok_or_else(|| McpError::invalid_params("Source address required", None))?,
        expected_source_chain_id: scope
            .expected_source_chain_id
            .ok_or_else(|| McpError::invalid_params("Source chain required", None))?,
        destination_chain: chain.into(),
        destination_safe: scope.destination_safe.clone(),
        expected_destination_safe: scope.expected_destination_safe,
        return_to: scope
            .return_to
            .ok_or_else(|| McpError::invalid_params("Return context required", None))?,
    };
    crate::onboard::add_chain_context::read(settings, &args)
        .map(Some)
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))
}

/// An RPC change on a network with a configured Safe needs no setup scope, whatever setup progress
/// is saved there; it changes only the URL. A scope may still be passed, but only one that names a
/// configured Safe on this network exactly and carries no add-a-network fields; any other scope, and
/// any network with no configured Safe yet, keeps the setup rules.
fn set_up_chain_rpc_change(
    settings: &Settings,
    chain: &str,
    scope: Option<&crate::onboard::setup_scope::Scope>,
) -> bool {
    if !crate::onboard::setup_scope::configured_on(settings, chain) {
        return false;
    }
    let Some(scope) = scope else {
        return true;
    };
    let chain_id = crate::kit_chain::network_by_key(chain).map(|n| n.chain_id);
    scope.source_safe.is_none()
        && crate::onboard::setup_scope::add_chain_fields_present(scope).is_empty()
        && Some(scope.expected_destination_chain_id) == chain_id
        && scope
            .destination_safe
            .as_ref()
            .and_then(|name| settings.machines.get(name))
            .is_some_and(|cfg| {
                !cfg.safe.is_zero()
                    && Some(cfg.safe) == scope.expected_destination_safe
                    && crate::chain::chain_id_for(&cfg.chain) == chain_id
            })
}

/// A running watchdog still on the previous connection. The read-only build runs no watchdog.
#[cfg(feature = "write")]
fn watchdog_uses_previous_rpc(settings: &Settings, chain: &str) -> bool {
    crate::watchdog_settings::running_with_previous_rpc(settings, chain)
}
#[cfg(not(feature = "write"))]
fn watchdog_uses_previous_rpc(_settings: &Settings, _chain: &str) -> bool {
    false
}

/// The answer after a connection change on a network with a configured Safe: the connection is in
/// use, saved setup progress is kept, and a watchdog still on the old one picks up the new one.
/// Never a setup step.
fn set_up_chain_rpc_next(
    chain: &str,
    setup_progress_saved: bool,
    watchdog_restart_required: bool,
) -> String {
    let name = crate::kit_chain::display_name(chain);
    let mut next = if setup_progress_saved {
        format!(
            "The new {name} network connection is active now. The saved setup progress on this network is kept as it was."
        )
    } else {
        format!("The new {name} network connection is active now. Nothing else needs to be set up.")
    };
    if watchdog_restart_required {
        next.push_str(" The watchdog is still using the previous connection: read get_watchdog_settings for each Safe it watches on this network, show the user its restart review, and after they confirm run restart_watchdog with that answer's restart.call_args exactly as given (never the nested restart.review).");
    }
    next
}

// Only the destination's RPC availability may change the context revision in this operation;
// unrelated receipts, owners and selection are never blessed.
fn rpc_context_transition_matches(
    before: Option<&serde_json::Value>,
    after: Option<&serde_json::Value>,
) -> bool {
    let without_rpc = |v: &serde_json::Value| {
        let mut v = v.clone();
        v.as_object_mut().unwrap().remove("revision");
        v["destination"]
            .as_object_mut()
            .unwrap()
            .remove("rpc_status");
        v
    };
    match (before, after) {
        (None, None) => true,
        (Some(before), Some(after)) => without_rpc(before) == without_rpc(after),
        _ => false,
    }
}

impl Service {
    /// On a disposable proof fork, create this Safe's module as the Safe, exactly as the onboarding
    /// batch will (same predicted address, walled init, salt and source-specific call). Fork only:
    /// nothing here is a call anyone signs or receives.
    #[cfg(feature = "write")]
    pub(crate) async fn fork_only_module_creation(
        &self,
        session: &crate::owner_tx::sim::SafeForkSession,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> Result<(), String> {
        use crate::onboard::setup_batch::ModulePrediction;
        match self.module_prediction(cfg).await {
            ModulePrediction::Read {
                predicted,
                code_empty: true,
                creation,
            } if predicted == cfg.module => {
                let call = crate::onboard::setup_batch::module_creation_call(
                    machine, cfg, predicted, &creation,
                )?;
                let (batch, _) = crate::owner_tx::build_batch(
                    "fork-only module creation",
                    "proof fork only",
                    crate::chain::chain_id_for(&cfg.chain).unwrap_or_default(),
                    cfg.safe,
                    0,
                    &[call],
                )
                .map_err(|e| e.to_string())?;
                session.apply(&batch, 0).await.map(|_| ()).map_err(|_| {
                    "the module couldn't be created on the proof fork; nothing was composed"
                        .to_string()
                })
            }
            other => Err(
                crate::onboard::setup_batch::module_refusal(cfg, true, true, &other)
                    .unwrap_or_else(|| {
                        "this Safe's module can't be proven on a fork; nothing was composed".into()
                    }),
            ),
        }
    }

    /// When this install recorded `cfg.module` as the module its owner batch creates, and the creation
    /// re-predicted from the live implementation no longer lands there, the module is planned again, only
    /// when its step never executed ([`crate::onboard::quick_setup::replan_decision`]). The config's module
    /// entry and the module receipt are rewritten, the receipt recording old -> new. Otherwise (and on any
    /// unread fact) refused. Returns the machine's config as it now stands.
    /// `pub` (hidden) only so the switch-on fork e2e can drive it.
    #[doc(hidden)]
    pub async fn replan_module_if_updated(
        &self,
        machine: &str,
        cfg: crate::settings::MachineConfig,
    ) -> Result<crate::settings::MachineConfig, McpError> {
        use crate::onboard::quick_setup as qs;
        let refuse = |why: String, code: &str| module_step_refusal(&why, code);
        let state_dir = self.settings().state_dir();
        let store = qs::Store::new(state_dir.join("quick-setup"));
        // A re-plan whose config rewrite didn't finish is finished first (acting process only).
        let finished = {
            let _config_write = self.config_write_guard().await;
            self.finish_pending_replan(machine)?
        };
        let cfg = match finished {
            false => cfg,
            true => {
                self.refresh_after_replan().await?;
                self.machine_cfg(machine)?
            }
        };
        let orbit_chain = chain_is_switched(&cfg.chain);
        // An unreadable receipt is never "absent" on a switched chain.
        let recorded = module_receipt_for_replan(&store, &cfg.chain, orbit_chain)?;
        // On a switched chain, a module this install has no receipt for is planned like a new one.
        if !recorded
            .as_ref()
            .is_some_and(|r| r.actual == Some(cfg.module))
        {
            if !orbit_chain {
                return Ok(cfg);
            }
            return self.replan_unrecorded_module(machine, cfg, recorded).await;
        }
        let Some(receipt) = recorded
            // Only an OrbitProvider receipt is ever re-planned.
            .filter(|r| {
                r.detail.get(qs::MODULE_SOURCE_KEY).map(String::as_str)
                    == Some(crate::chain::module_factory::SOURCE_ORBIT_PROVIDER)
            })
        else {
            return Ok(cfg);
        };
        let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) else {
            return Ok(cfg);
        };
        let creation = qs::recorded_module_creation(&receipt, chain_id)
            .map_err(|why| refuse(why, "module_receipt_unreadable"))?;
        let providers = self.providers();
        let p = providers
            .get(&cfg.chain)
            .map_err(|e| refuse(e.to_string(), "module_creation_unverified"))?;
        let lands = qs::module_creation_still_lands(p, &creation, cfg.safe, cfg.module).await;
        if let Err(why) = &lands
            && why != crate::chain::module_factory::MODULE_UPDATED
        {
            return Err(refuse(why.clone(), "module_creation_unverified"));
        }
        let in_owner_batch = receipt
            .detail
            .get(qs::IN_OWNER_BATCH_KEY)
            .map(String::as_str)
            == Some("true");
        let code_empty = alloy::providers::Provider::get_code_at(p, cfg.module)
            .await
            .map(|c| c.is_empty())
            .map_err(|e| e.to_string());
        let enabled = crate::chain::module::ISafe::new(cfg.safe, p)
            .isModuleEnabled(cfg.module)
            .call()
            .await
            .map_err(|e| e.to_string());
        // Still landing where planned and the address free (or the Safe's own, enabled module): nothing to
        // re-plan. Code there that the Safe hasn't enabled was not made by its atomic batch: occupied, so it
        // is planned again (next salt).
        if lands.is_ok() {
            match (&code_empty, &enabled) {
                (Ok(true), _) | (_, Ok(true)) => return Ok(cfg),
                (Ok(false), Ok(false)) => {}
                _ => {
                    let why = code_empty.as_ref().err().or(enabled.as_ref().err());
                    return Err(refuse(
                        format!(
                            "{} ({})",
                            qs::MODULE_REPLAN_UNREAD,
                            why.map(String::as_str).unwrap_or_default()
                        ),
                        "module_creation_unverified",
                    ));
                }
            }
        }
        qs::replan_decision(in_owner_batch, code_empty, enabled)
            .map_err(|why| module_step_refusal(&why, replan_refusal_code(&why)))?;
        // An address planned before that a replaced batch switched on must be switched off first.
        let earlier =
            qs::replanned_from(&receipt).map_err(|why| refuse(why, "module_receipt_unreadable"))?;
        match qs::replanned_landing(&qs::replanned_enabled(p, cfg.safe, &earlier).await) {
            Some(qs::Landing::NotLanded) => {
                return Err(refuse(qs::MODULE_NOT_LANDED.into(), "module_not_landed"));
            }
            Some(qs::Landing::CouldNotCheck(why)) => {
                return Err(refuse(
                    format!("{} ({why})", qs::MODULE_REPLAN_UNREAD),
                    "module_creation_unverified",
                ));
            }
            _ => {}
        }
        let (new_module, new_creation) = qs::planned_module_creation(p, cfg.safe, None)
            .await
            .map_err(|why| refuse(why, "module_creation_unverified"))?;
        let deploy_block = receipt
            .detail
            .get("deploy_block")
            .and_then(|b| b.parse().ok());
        self.commit_replan(
            machine,
            &cfg,
            Some(&receipt),
            new_module,
            &new_creation,
            deploy_block,
        )
        .await
    }

    /// On a chain whose current source is Orbit's provider, the configured module has no receipt in this
    /// install, so Orbit can't tell it was made by this Safe's atomic batch. Unless the Safe has it
    /// enabled (then it is in use, and nothing changes), it is planned again like a new module: the next
    /// free salt, the old address watched. Never a dead end.
    async fn replan_unrecorded_module(
        &self,
        machine: &str,
        cfg: crate::settings::MachineConfig,
        prior: Option<crate::onboard::quick_setup::Receipt>,
    ) -> Result<crate::settings::MachineConfig, McpError> {
        use crate::onboard::quick_setup as qs;
        let refuse = |why: String, code: &str| module_step_refusal(&why, code);
        if cfg.module == alloy::primitives::Address::ZERO {
            return Ok(cfg);
        }
        let providers = self.providers();
        let p = providers
            .get(&cfg.chain)
            .map_err(|e| refuse(e.to_string(), "module_creation_unverified"))?;
        // First, the Safe's own module. Enabled is in use: unchanged, whatever the network's receipt slot holds.
        let enabled = crate::chain::module::ISafe::new(cfg.safe, p)
            .isModuleEnabled(cfg.module)
            .call()
            .await
            .map_err(|e| e.to_string());
        let (new_module, new_creation) = match enabled {
            Ok(true) => return Ok(cfg),
            Err(why) => {
                return Err(refuse(
                    format!("{} ({why})", qs::MODULE_REPLAN_UNREAD),
                    "module_creation_unverified",
                ));
            }
            Ok(false) => {
                // A module Makina's factory already created for this configuration is kept as configured.
                match legacy_makina_module(p, &cfg).await {
                    Ok(true) => return Ok(cfg),
                    Ok(false) => {}
                    Err(why) => {
                        return Err(refuse(
                            format!("{} ({why})", qs::MODULE_REPLAN_UNREAD),
                            "module_creation_unverified",
                        ));
                    }
                }
                qs::planned_module_creation(p, cfg.safe, None)
                    .await
                    .map_err(|why| refuse(why, "module_creation_unverified"))?
            }
        };
        if !unrecorded_module_needs_replan(cfg.module, new_module) {
            return Ok(cfg);
        }
        // A re-plan would be written. A receipt for another address gets the receipt path's gates first; one
        // that is another wallet's is never touched.
        let safe_receipt = qs::Store::new(self.settings().state_dir().join("quick-setup"))
            .get(&cfg.chain, qs::QuickSetupState::SafeDeployed)
            .map_err(|e| refuse(e.to_string(), "module_receipt_unreadable"))?;
        if let Some(prior) = &prior {
            if qs::module_receipt_safe(prior, safe_receipt.as_ref()) != Some(cfg.safe) {
                return Err(refuse(
                    qs::MODULE_ONE_WALLET_PER_NETWORK.into(),
                    "one_wallet_per_network",
                ));
            }
            if let Some((why, code)) = unrecorded_prior_refusal(p, cfg.safe, prior).await {
                return Err(refuse(why, code));
            }
        }
        let deploy_block =
            safe_receipt.and_then(|r| r.detail.get("deploy_block").and_then(|b| b.parse().ok()));
        self.commit_replan(
            machine,
            &cfg,
            prior.as_ref(),
            new_module,
            &new_creation,
            deploy_block,
        )
        .await
    }

    /// The re-plan's writes, from `cfg.module` to `new_module` (see
    /// [`Self::replan_module_if_updated`]). `prior`: the Safe's module
    /// receipt before, whose re-plan history is kept.
    async fn commit_replan(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        prior: Option<&crate::onboard::quick_setup::Receipt>,
        new_module: alloy::primitives::Address,
        new_creation: &crate::onboard::setup_batch::ModuleCreation,
        deploy_block: Option<u64>,
    ) -> Result<crate::settings::MachineConfig, McpError> {
        use crate::onboard::quick_setup as qs;
        let refuse = |why: String, code: &str| {
            McpError::invalid_params(
                crate::redact::scrub(&why),
                Some(serde_json::json!({"code": code})),
            )
        };
        // The re-plan writes this Safe's receipt and config, so only the acting Orbit (single-instance lock) does it.
        if !self.acts_for_state_dir() {
            return Err(refuse(qs::MODULE_REPLAN_NOT_ACTING.into(), "not_acting"));
        }
        let store = qs::Store::new(self.settings().state_dir().join("quick-setup"));
        let mut written = qs::module_in_owner_batch_receipt_for(
            &cfg.chain,
            new_module,
            deploy_block,
            new_creation,
        );
        let history = replan_history_for(prior, cfg.module)
            .map_err(|why| refuse(why, "module_receipt_unreadable"))?;
        written
            .detail
            .insert(qs::MODULE_REPLANNED_FROM_KEY.to_string(), history);
        written
            .detail
            .insert(qs::MODULE_SAFE_KEY.to_string(), format!("{:?}", cfg.safe));
        // The receipt first, as the intent (it names the new module and marks the config rewrite pending),
        // then the config, then the marker cleared; each write is a temporary file and a rename. A crash in
        // between leaves the marker, and the next acting load (or prepare) finishes the rewrite.
        written.detail.insert(
            qs::MODULE_REPLAN_PENDING_KEY.to_string(),
            format!("{:?}", cfg.module),
        );
        // The old reviews are marked superseded before anything else is written (idempotent), so a crash
        // never leaves the old setup approvable.
        #[cfg(feature = "write")]
        super::finalize_setup::mark_reviews_superseded(
            &self.settings().state_dir(),
            machine,
            cfg.module,
            new_module,
        )
        .map_err(|why| refuse(why, "review_supersede_failed"))?;
        let config_write = self.config_write_guard().await;
        store
            .put_atomic(&written)
            .map_err(|e| refuse(e.to_string(), "receipt_write_failed"))?;
        self.finish_pending_replan_locked(machine)?;
        drop(config_write);
        self.refresh_after_replan().await?;
        let now = self.machine_cfg(machine)?;
        if now.module != new_module {
            return Err(refuse(
                qs::MODULE_REPLAN_NOT_LOADED.into(),
                "config_reload_failed",
            ));
        }
        Ok(now)
    }

    /// Whether this process holds the single-instance (acting) role.
    pub(crate) fn acts_for_state_dir(&self) -> bool {
        matches!(
            *self.inner.lock_role.read().unwrap(),
            Some(crate::single_instance::Role::Acting { .. })
        )
    }

    /// Reload after a re-plan's config rewrite; a reload that fails is reported, never ignored.
    async fn refresh_after_replan(&self) -> Result<(), McpError> {
        let report = self.apply_refresh().await;
        if report["config"] == "invalid_kept_previous" {
            return Err(McpError::invalid_params(
                crate::redact::scrub(&format!(
                    "{} ({})",
                    crate::onboard::quick_setup::MODULE_REPLAN_NOT_LOADED,
                    report["error"].as_str().unwrap_or_default()
                )),
                Some(serde_json::json!({"code": "config_reload_failed"})),
            ));
        }
        Ok(())
    }

    /// Finish a re-plan of `machine` whose receipt names the new module with the `replan_pending` marker:
    /// mark the old reviews superseded, rewrite the config's module from the old address, and clear the
    /// marker. `Ok(true)` when the config was rewritten (reload it). Acting process only.
    pub(crate) fn finish_pending_replan(&self, machine: &str) -> Result<bool, McpError> {
        let pending = self.pending_replan(machine)?;
        if pending.is_none() {
            return Ok(false);
        }
        if !self.acts_for_state_dir() {
            return Err(McpError::invalid_params(
                crate::onboard::quick_setup::MODULE_REPLAN_NOT_ACTING,
                Some(serde_json::json!({"code": "not_acting"})),
            ));
        }
        self.finish_pending_replan_locked(machine)
    }

    /// The pending re-plan's receipt for `machine`, if any.
    fn pending_replan(
        &self,
        machine: &str,
    ) -> Result<Option<crate::onboard::quick_setup::Receipt>, McpError> {
        use crate::onboard::quick_setup as qs;
        let cfg = self.machine_cfg(machine)?;
        let store = qs::Store::new(self.settings().state_dir().join("quick-setup"));
        Ok(store
            .get(&cfg.chain, qs::QuickSetupState::ModuleDeployed)
            .ok()
            .flatten()
            .filter(|r| r.detail.contains_key(qs::MODULE_REPLAN_PENDING_KEY)))
    }

    /// [`Self::finish_pending_replan`] with the caller holding the config
    /// write guard (or at boot, before anything else writes).
    fn finish_pending_replan_locked(&self, machine: &str) -> Result<bool, McpError> {
        use crate::onboard::quick_setup as qs;
        let refuse = |why: String, code: &str| {
            McpError::invalid_params(
                crate::redact::scrub(&why),
                Some(serde_json::json!({"code": code})),
            )
        };
        let Some(mut receipt) = self.pending_replan(machine)? else {
            return Ok(false);
        };
        let cfg = self.machine_cfg(machine)?;
        let state_dir = self.settings().state_dir();
        let old: alloy::primitives::Address = receipt.detail[qs::MODULE_REPLAN_PENDING_KEY]
            .parse()
            .map_err(|_| refuse(qs::MODULE_REPLAN_UNREAD.into(), "module_receipt_unreadable"))?;
        let Some(new) = receipt.actual else {
            return Err(refuse(
                "this wallet's module record names no module; nothing was prepared".into(),
                "module_receipt_unreadable",
            ));
        };
        // Reviewed batches exist only in the read-write build.
        #[cfg(feature = "write")]
        super::finalize_setup::mark_reviews_superseded(&state_dir, machine, old, new)
            .map_err(|why| refuse(why, "review_supersede_failed"))?;
        let rewritten = if cfg.module == old {
            crate::safe_config::rewrite_module(&self.settings().config_path(), machine, old, new)
                .map_err(|e| refuse(format!("config write: {e}"), "config_write_failed"))?;
            true
        } else if cfg.module == new {
            false
        } else {
            return Err(refuse(
                "this wallet's module in the settings is neither the one planned before nor the \
                 one planned now, so Orbit didn't change it; check this wallet's settings"
                    .into(),
                "config_write_failed",
            ));
        };
        receipt.detail.remove(qs::MODULE_REPLAN_PENDING_KEY);
        qs::Store::new(state_dir.join("quick-setup"))
            .put_atomic(&receipt)
            .map_err(|e| refuse(e.to_string(), "receipt_write_failed"))?;
        Ok(rewritten)
    }

    /// At an acting start, finish every re-plan a crash left half-done, then reload once.
    pub(crate) fn spawn_finish_pending_replans(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let svc = self.clone();
        handle.spawn(async move {
            let machines: Vec<String> = svc.settings().machines.keys().cloned().collect();
            let mut rewrote = false;
            for machine in machines {
                let guard = svc.config_write_guard().await;
                match svc.finish_pending_replan(&machine) {
                    Ok(changed) => rewrote |= changed,
                    Err(e) => tracing::warn!(
                        machine = %machine,
                        error = %e.message,
                        "a module re-plan couldn't be finished"
                    ),
                }
                drop(guard);
            }
            if rewrote && let Err(e) = svc.refresh_after_replan().await {
                tracing::warn!(error = %e.message, "a finished module re-plan didn't reload");
            }
        });
    }

    /// Whether this Safe's module comes from Orbit's provider: its recorded source when this install
    /// recorded the module (an unreadable record answers yes: fail closed), otherwise the chain's current source.
    pub(crate) fn module_from_orbit_provider(&self, cfg: &crate::settings::MachineConfig) -> bool {
        use crate::chain::module_factory::ModuleSource;
        match crate::onboard::quick_setup::recorded_module_creation_for(
            &self.settings().state_dir(),
            &cfg.chain,
            cfg.module,
        ) {
            Some(Ok(creation)) => matches!(creation.source, ModuleSource::OrbitProvider { .. }),
            Some(Err(_)) => true,
            None => crate::chain::chain_id_for(&cfg.chain)
                .and_then(crate::chain::module_factory::module_source_for_chain)
                .is_some_and(|s| matches!(s, ModuleSource::OrbitProvider { .. })),
        }
    }

    /// Whether a batch for this Safe may switch on only the module it creates itself
    /// ([`crate::onboard::setup_batch::orphan_enable_refusal`]): the Safe's module comes from Orbit's
    /// provider. A configured module this install has no record of that Makina's factory already
    /// created keeps the rule it was configured under; a read that doesn't answer keeps the stricter one.
    pub(crate) async fn enable_only_with_creation(
        &self,
        cfg: &crate::settings::MachineConfig,
    ) -> bool {
        if !self.module_from_orbit_provider(cfg) {
            return false;
        }
        let recorded = crate::onboard::quick_setup::recorded_module_creation_for(
            &self.settings().state_dir(),
            &cfg.chain,
            cfg.module,
        );
        if recorded.is_some() {
            return true;
        }
        match self.providers().get(&cfg.chain) {
            Ok(p) => !matches!(legacy_makina_module(p, cfg).await, Ok(true)),
            Err(_) => true,
        }
    }

    /// [`Self::module_prediction`] only when the requirements say the module
    /// is missing; otherwise nothing to create, so nothing is read.
    pub(crate) async fn module_prediction_if_missing(
        &self,
        cfg: &crate::settings::MachineConfig,
        pairs: &[(
            crate::setup::requirements::Requirement,
            crate::setup::CheckStatus,
        )],
    ) -> crate::onboard::setup_batch::ModulePrediction {
        let missing = pairs.iter().any(|(r, s)| {
            matches!(r, crate::setup::requirements::Requirement::ModuleExists)
                && *s == crate::setup::CheckStatus::Missing
        });
        if missing {
            self.module_prediction(cfg).await
        } else {
            crate::onboard::setup_batch::ModulePrediction::NotRead
        }
    }

    /// The module this Safe's own `createModuleFree` creates, read live from the factory and registry,
    /// and whether any code is at it. One read for every planner caller.
    pub(crate) async fn module_prediction(
        &self,
        cfg: &crate::settings::MachineConfig,
    ) -> crate::onboard::setup_batch::ModulePrediction {
        use crate::onboard::setup_batch::ModulePrediction;
        let providers = self.providers();
        let p = match providers.get(&cfg.chain) {
            Ok(p) => p,
            Err(e) => return ModulePrediction::Unreadable(crate::redact::scrub(&e.to_string())),
        };
        // Receipt first: a module this install recorded is created as recorded (its source and salt),
        // whatever the chain's source is now.
        let recorded = crate::onboard::quick_setup::recorded_module_creation_for(
            &self.settings().state_dir(),
            &cfg.chain,
            cfg.module,
        );
        let planned = match recorded {
            Some(Ok(creation)) => crate::onboard::quick_setup::predicted_module_with(
                p,
                creation.source,
                cfg.safe,
                creation.salt,
            )
            .await
            .map(|predicted| (predicted, creation)),
            Some(Err(why)) => Err(why),
            None => crate::onboard::quick_setup::planned_module_creation(p, cfg.safe, None).await,
        };
        match planned {
            Ok((predicted, creation)) => {
                match alloy::providers::Provider::get_code_at(p, predicted).await {
                    Ok(code) => ModulePrediction::Read {
                        predicted,
                        code_empty: code.is_empty(),
                        creation,
                    },
                    Err(e) => ModulePrediction::Unreadable(crate::redact::scrub(&format!(
                        "code at {predicted}: {e}"
                    ))),
                }
            }
            Err(why) => ModulePrediction::Unreadable(why),
        }
    }

    pub(super) fn subscription_payer(
        &self,
        machine: &str,
    ) -> Result<crate::onboard::subscription_consent::Payer, McpError> {
        let cfg = self.machine_cfg(machine)?;
        let payer = crate::onboard::subscription_consent::Payer {
            safe: machine.into(),
            chain: cfg.chain.clone(),
            chain_id: crate::chain::chain_id_for(&cfg.chain).unwrap_or(0),
            safe_address: cfg.safe,
            module_address: cfg.module,
        };
        payer
            .validate()
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        Ok(payer)
    }

    /// Shared fresh producer for review, confirmation and the pre-collection gate.
    pub(crate) async fn current_subscription_quote(
        &self,
        machine: &str,
        tier: &str,
    ) -> Result<crate::onboard::subscription_consent::Quote, McpError> {
        let payer = self.subscription_payer(machine)?;
        let settings = self.settings();
        let configured = settings.packages.catalog_url.as_deref().ok_or_else(|| {
            McpError::invalid_params("No verified subscription catalog configured", None)
        })?;
        let (url, bearer) = self.effective_catalog_fetch(configured, None)?;
        let index = crate::packages::catalog::fetch_verified_pricing(
            &url,
            &settings.packages.trusted_curators,
            bearer.as_deref(),
        )
        .await
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let providers = self.providers();
        let provider = providers
            .get("base")
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        let chain_id = crate::chain::read_cache::chain_id(provider)
            .await
            .map_err(|_| McpError::internal_error("Base billing RPC unavailable", None))?;
        let decimals = crate::chain::module::IERC20::new(crate::onboard::subscribe::USDC, provider)
            .decimals()
            .call()
            .await
            .map_err(|_| McpError::internal_error("Base billing token unavailable", None))?;
        if chain_id != 8453 || decimals != 6 {
            return Err(McpError::invalid_params(
                "Subscription hub chain/token mismatch",
                None,
            ));
        }
        if self.subscription_payer(machine)? != payer
            || self.settings().packages.catalog_url != settings.packages.catalog_url
            || self.settings().packages.trusted_curators != settings.packages.trusted_curators
        {
            return Err(McpError::invalid_params(
                "Subscription scope/catalog configuration changed during review",
                None,
            ));
        }
        crate::onboard::subscription_consent::from_verified_catalog(
            payer,
            crate::packages::catalog::feed_origin(&url),
            &index,
            tier,
            chrono::Utc::now().timestamp(),
        )
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))
    }

    /// Shared package gate for status, generation and proposal (including a caller-supplied batch).
    /// Recorded plans remain authoritative and are never silently repaired from the installed set.
    pub(super) fn onboarding_package_readiness(
        &self,
        machine: &str,
    ) -> Result<crate::onboard::setup_plan::PackageReadiness, McpError> {
        let settings = self.settings();
        let cfg = self.machine_cfg(machine)?;
        let chain_id = crate::chain::chain_id_for(&cfg.chain)
            .ok_or_else(|| McpError::invalid_params("Unknown execution chain", None))?;
        let installed =
            self.inner.packages.list(machine).map_err(|e| {
                McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
            })?;
        let plan = crate::onboard::setup_plan::resolve(&settings.state_dir(), &cfg.chain)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let confirmed =
            crate::onboard::setup_plan::selection_recorded(&settings.state_dir(), &cfg.chain)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        Ok(crate::onboard::setup_plan::package_readiness(
            plan.as_ref(),
            chain_id,
            &installed,
            confirmed,
            cfg.rootfile.is_none(),
        ))
    }

    /// The swap-only finish, read live: no rootfile, no reviewed binding, a zero live root, and the owner
    /// batch landed. An unreadable root is `false`, never a guess.
    pub(super) fn first_selection_open(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        live_root: Option<alloy::primitives::B256>,
    ) -> bool {
        if cfg.rootfile.is_some() {
            return false;
        }
        let state_dir = self.settings().state_dir();
        // An unreadable binding is not "absent": the answer is never a guess.
        let bound = state_dir
            .join("onboarding-finalization")
            .join(format!("{}.json", hex::encode(machine)))
            .try_exists();
        if bound.unwrap_or(true) {
            return false;
        }
        // `None` is an unreadable root, never zero.
        let Some(root) = live_root else {
            return false;
        };
        crate::onboard::setup_plan::setup_stage(
            &state_dir,
            &cfg.chain,
            &crate::onboard::setup_plan::LiveSetupFacts {
                live_root_zero: root == alloy::primitives::B256::ZERO,
                initial_binding: false,
                rootfile: false,
            },
        ) == Ok(crate::onboard::setup_plan::SetupStage::CompleteWithoutRoot)
    }
}

/// The configured names of real Safes, for a plain refusal.
fn configured_safe_names(settings: &Settings) -> Vec<String> {
    settings
        .machines
        .iter()
        .filter(|(_, cfg)| cfg.safe != Address::ZERO)
        .map(|(name, cfg)| format!("{name} ({})", crate::kit_chain::display_name(&cfg.chain)))
        .collect()
}

/// `safe` named a Safe that isn't configured.
fn unknown_safe_message(name: &str, settings: &Settings) -> String {
    let names = configured_safe_names(settings);
    if names.is_empty() {
        format!("There is no Safe named `{name}` in Orbit yet. Leave out `safe` to see setup.")
    } else {
        format!(
            "There is no Safe named `{name}` in Orbit. Pass `safe` as one of your Safes: {}.",
            names.join(", ")
        )
    }
}

/// Adding a network while several Safes could be its source. `safe` names the source; the refusal says so.
fn source_safe_error(
    settings: &Settings,
    destination: &str,
    requested: Option<&str>,
    reason: &str,
) -> McpError {
    let network = crate::kit_chain::display_name(destination);
    let names = configured_safe_names(settings);
    let message = match requested {
        Some(name) => format!(
            "`safe` names `{name}`, which isn't a Safe on another network that {network} can be \
             added from. Pass `safe` as the Safe to copy from: {}.",
            names.join(", ")
        ),
        None => format!(
            "More than one of your Safes could be the one {network} is added from. Call \
             get_onboarding_status again with `safe` set to the Safe to copy from: {}.",
            names.join(", ")
        ),
    };
    McpError::invalid_params(
        message,
        Some(serde_json::json!({
            "code": "source_safe_required",
            "argument": "safe",
            "detail": crate::redact::scrub(reason),
        })),
    )
}

/// Whether the proof fork lacks the Safe the batch is for (it is behind the network). An unread
/// answer is not "lacks": the batch's own simulation then decides.
#[cfg(feature = "write")]
async fn fork_lacks_the_safe(
    settings: &Settings,
    chain: &str,
    fork_url: &str,
    safe: Address,
) -> bool {
    let mut forked = settings.clone();
    forked.rpc_urls.insert(
        chain.to_string(),
        crate::settings::Endpoints::One(fork_url.to_string()),
    );
    let Ok(providers) = crate::chain::Providers::from_settings(&forked).await else {
        return false;
    };
    let Ok(p) = providers.get(chain) else {
        return false;
    };
    alloy::providers::Provider::get_code_at(p, safe)
        .await
        .is_ok_and(|code| code.is_empty())
}

/// A refusal of the module checks before the setup approval. A check the connection cut short says
/// that trying again can help (see [`crate::onboard::setup_batch::module_unverified_data`]).
fn module_step_refusal(why: &str, code: &str) -> McpError {
    let data = if code == "module_creation_unverified" {
        crate::onboard::setup_batch::module_unverified_data(
            crate::indexer::event_sync::is_failed_connection(why),
        )
    } else {
        serde_json::json!({"code": code})
    };
    McpError::invalid_params(crate::redact::scrub(why), Some(data))
}

/// The setup approval's last reads (the wallet's number and permissions, the newest block) come before
/// anything of it is saved: when the connection cut one short, trying again can help. A typed refusal
/// and any other cause stay as they are.
#[cfg(any(feature = "write", test))]
fn cut_read_says_retry(mut e: McpError) -> McpError {
    if e.data.is_none() {
        let data = crate::onboard::setup_batch::module_unverified_data(
            crate::indexer::event_sync::is_failed_connection(&e.message),
        );
        if data["retry"] == true {
            e.data = Some(data);
        }
    }
    e
}

/// The code for [`crate::onboard::quick_setup::replan_decision`]'s refusal: a fact it couldn't read
/// is an unfinished check, not an updated module.
fn replan_refusal_code(why: &str) -> &'static str {
    if why.starts_with(crate::onboard::quick_setup::MODULE_REPLAN_UNREAD) {
        "module_creation_unverified"
    } else {
        "module_updated"
    }
}

/// A batch that creates the module is delivered only when the fork proved it. When the check could
/// not run at all, the refusal says retrying can help (`retry: true`), so the owner page offers Try again.
pub(crate) fn simulation_unavailable_refusal(sim: serde_json::Value) -> McpError {
    McpError::invalid_params(
        "This setup creates your Safe's module, and Orbit couldn't simulate it just now, so it wasn't prepared. Nothing was sent; try again in a moment.",
        Some(serde_json::json!({
            "code": "module_creation_unverified",
            "retry": true,
            "simulation": sim,
        })),
    )
}

/// The simulation could not be trusted (its fork was behind the network), so nothing was prepared.
/// Typed as the module check that could not run, retryable.
#[cfg(feature = "write")]
fn simulation_not_ready_refusal() -> McpError {
    McpError::invalid_params(
        "Orbit's check of your setup wasn't ready yet (its copy of the network hadn't caught up \
         with your new Safe), so the setup wasn't prepared. Nothing was sent; try again in a moment.",
        Some(serde_json::json!({
            "code": super::write_tools::MODULE_CREATION_UNVERIFIED,
            "retry": true,
            "reason": "simulation_behind_network",
        })),
    )
}

/// The chat wording of the setup review's protection line: same figures; no promise that protection
/// turns on by itself.
#[cfg(any(feature = "write", test))]
fn chat_protection_words(disclosure: &mut serde_json::Value) {
    if let Some(words) = disclosure["words"].as_str() {
        disclosure["words"] = serde_json::json!(words.replacen(
            "Orbit also turns on protection:",
            "After setup, Orbit asks you once to approve protection:",
            1
        ));
    }
    disclosure["automatic"] = serde_json::json!(false);
}

/// A module exists once the owner's setup batch that creates it landed (its receipt is written only
/// then), not when its address was planned.
#[cfg(any(feature = "write", test))]
fn module_landed(store: &crate::onboard::quick_setup::Store, chain: &str) -> bool {
    use crate::onboard::quick_setup::QuickSetupState as Step;
    store
        .get(chain, Step::ModuleDeployed)
        .ok()
        .flatten()
        .and_then(|r| r.actual)
        .is_some()
        && store
            .get(chain, Step::BatchProposed)
            .ok()
            .flatten()
            .is_some()
}

/// Protection stopped and is the one step left: start it again.
pub(crate) const PROTECTION_RESTART_NEXT: &str = "Protection stopped and isn't watching this wallet. \
     Call prepare_watchdog with the arguments in protection_restart to start it again. When it \
     answers with status healthy, tell the user protection is back on.";

/// `next` names prepare_watchdog when a stopped watchdog (`protection_restart`) is the real step:
/// the one step left on the rail, or while the owner wallets read is only a wait.
fn protection_restart_next(body: &mut serde_json::Value, protection_is_the_step: bool) {
    if body["protection_restart"].is_object()
        && (protection_is_the_step || body["next"] == OWNERS_UNREAD_NEXT)
    {
        body["next"] = serde_json::json!(PROTECTION_RESTART_NEXT);
    }
}

#[cfg(test)]
mod protection_restart_next_tests {
    use super::*;

    #[test]
    fn a_stopped_watchdog_is_the_next_step_when_nothing_else_is() {
        let restart = serde_json::json!({"tool": "prepare_watchdog", "args": {"safe": "hl"}});
        // Owner wallets unread: no more "Nothing needs doing".
        let mut b = serde_json::json!({"next": OWNERS_UNREAD_NEXT, "protection_restart": restart});
        protection_restart_next(&mut b, false);
        assert_eq!(b["next"], PROTECTION_RESTART_NEXT);
        assert!(PROTECTION_RESTART_NEXT.contains("prepare_watchdog"));
        assert!(!PROTECTION_RESTART_NEXT.contains("open_owner_wizard"));
        // The user hears "wallet", and "back on" only after prepare_watchdog's own "healthy".
        assert!(!PROTECTION_RESTART_NEXT.contains("Safe"));
        assert!(PROTECTION_RESTART_NEXT.contains("status healthy"));
        // Product's wording pass (0.1.19): no "Nothing else needs doing now".
        assert!(!PROTECTION_RESTART_NEXT.contains("Nothing else"));
        // Only protection left on the rail: never the setup page.
        let mut b = serde_json::json!({"next": "Call open_owner_wizard: ...", "protection_restart": restart});
        protection_restart_next(&mut b, true);
        assert_eq!(b["next"], PROTECTION_RESTART_NEXT);
        // Other steps still left: the wizard hand-over stays.
        let mut b = serde_json::json!({"next": "Call open_owner_wizard: ...", "protection_restart": restart});
        protection_restart_next(&mut b, false);
        assert_eq!(b["next"], "Call open_owner_wizard: ...");
        // Protection not stopped: nothing changes.
        let mut b = serde_json::json!({"next": OWNERS_UNREAD_NEXT});
        protection_restart_next(&mut b, true);
        assert_eq!(b["next"], OWNERS_UNREAD_NEXT);
    }
}

/// The Safe's owner wallets could not be read.
const OWNERS_UNREAD_NEXT: &str = "Orbit couldn't confirm the Safe's owner wallets just now. \
     Nothing needs doing: check get_onboarding_status again in a minute. Nothing is sent until \
     the owner wallets are read.";

/// Whether the first setup's reviewed batch is with the owner: its file was downloaded, or it was
/// handed to Safe's service and that attempt was not refused. Nothing is read from the network.
#[cfg(feature = "write")]
pub(crate) fn batch_handed_over(
    state: &std::path::Path,
    chain_id: u64,
    safe: Address,
    digest: alloy::primitives::B256,
) -> bool {
    use super::proposal_journal as journal;
    journal::owner_exported(state, chain_id, safe, digest)
        || queued_for_the_owner(state, chain_id, safe, digest)
}

/// Whether the batch was handed to Safe's service and that attempt was not refused.
#[cfg(feature = "write")]
fn queued_for_the_owner(
    state: &std::path::Path,
    chain_id: u64,
    safe: Address,
    digest: alloy::primitives::B256,
) -> bool {
    use super::proposal_journal as journal;
    let attempted = journal::reviewed_attempt_path(state, chain_id, safe, digest)
        .is_ok_and(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file()));
    let refused = matches!(
        journal::read_answer(state, chain_id, safe, digest),
        Ok(Some(answer)) if answer["outcome"] == "refused"
    );
    attempted && !refused
}

fn first_root_outside_selection(
    state_dir: &std::path::Path,
    machine: &str,
    installs_first_root: bool,
    plan: Option<&crate::onboard::setup_plan::SetupPlan>,
    composed_root: Option<alloy::primitives::B256>,
) -> Option<&'static str> {
    if !installs_first_root {
        return None;
    }
    let (Some(plan), Some(root)) = (plan, composed_root) else {
        return None;
    };
    let preimage = crate::compose::load_caliber_for_root(state_dir, machine, &format!("{root:?}"));
    crate::onboard::initial_permissions::only_selected_packages(
        preimage.as_ref().map(|p| &p.doc),
        plan,
    )
    .err()
}

/// A composed root the batch installs as the first root (live root zero, `setAllowedInstrRoot` in the
/// batch) may do so only if its stored preimage names no package outside the confirmed selection,
/// passed explicitly; the answer never depends on which file is newest. `None` means nothing to refuse.
pub(super) fn first_root_refusal(
    message: &'static str,
    machine: &str,
    plan: &crate::onboard::setup_plan::SetupPlan,
) -> McpError {
    let add_packages: Vec<serde_json::Value> = plan
        .package_ids
        .iter()
        .map(|id| serde_json::json!({"package_id": id}))
        .collect();
    McpError::invalid_params(
        message,
        Some(serde_json::json!({
            "code": "first_root_outside_selection",
            "next_action": {"tool": "compose_root",
                "args": {"safe": machine, "add_packages": add_packages}},
        })),
    )
}

/// Whether two connection addresses name the same endpoint: same scheme, host (any case), port, path
/// (a trailing slash aside) and query. Anything that doesn't parse is compared as written.
fn same_endpoint(a: &str, b: &str) -> bool {
    let norm = |u: &str| {
        reqwest::Url::parse(u.trim()).ok().map(|u| {
            (
                u.scheme().to_string(),
                u.host_str().map(str::to_ascii_lowercase),
                u.port_or_known_default(),
                u.path().trim_end_matches('/').to_string(),
                u.query().map(str::to_string),
            )
        })
    };
    match (norm(a), norm(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a.trim() == b.trim(),
    }
}

/// `result` (one JSON text answer) with `key` set to `value`; any other shape is returned as it was.
#[cfg(feature = "write")]
fn with_field(mut result: CallToolResult, key: &str, value: serde_json::Value) -> CallToolResult {
    if let [content] = result.content.as_mut_slice()
        && let Some(text) = content.as_text()
        && let Ok(serde_json::Value::Object(mut body)) =
            serde_json::from_str::<serde_json::Value>(&text.text)
    {
        body.insert(key.to_string(), value);
        *content = Content::text(json_pretty(&serde_json::Value::Object(body)));
    }
    result
}

/// The owner's sentence for a connection address `record_rpc_profile` refuses by its form. It never
/// repeats the address.
pub(crate) const CONNECTION_ADDRESS_INVALID_WORDS: &str =
    "Use an address that starts with https://. Only a node on this computer can use http://.";

/// `record_rpc_profile`'s refusal of an address by its form: the agent's `message` as before, with a stable
/// `code` and the owner's sentence in `data`.
fn connection_address_invalid(message: impl Into<std::borrow::Cow<'static, str>>) -> McpError {
    McpError::invalid_params(
        message,
        Some(serde_json::json!({
            "code": "connection_address_invalid",
            "owner_words": CONNECTION_ADDRESS_INVALID_WORDS,
        })),
    )
}

/// `record_rpc_profile`'s refusal when a connection did not answer, could not be read, or answered as
/// another network (`connection_wrong_network`). The owner's sentence names the network, never the address.
/// A connection Orbit's reference check refused; the page shows `owner_words`.
fn adoption_refused(r: crate::onboard::reference_rpc::AdoptionRefusal) -> McpError {
    McpError::invalid_params(
        r.sentence(),
        Some(serde_json::json!({
            "code": r.code(),
            "retry": r.retry(),
            "owner_words": r.sentence(),
        })),
    )
}

fn connection_probe_failed(chain: &str, error: &str) -> McpError {
    let code = if crate::onboard::rpc_choice::is_wrong_network_identity_error(error) {
        "connection_wrong_network"
    } else {
        "connection_unreachable"
    };
    let network = crate::kit_chain::display_name(chain);
    // "an Ethereum", "a Base": the article follows the network's name.
    let article = if network.starts_with(['A', 'E', 'I', 'O', 'U']) {
        "an"
    } else {
        "a"
    };
    let owner_words = format!(
        "Orbit couldn't reach {article} {network} connection at this address. Check the address and try again."
    );
    McpError::invalid_params(
        crate::redact::scrub(error),
        Some(serde_json::json!({
            "code": code,
            "owner_words": owner_words,
        })),
    )
}

/// When `chain`'s configured primary connection is the owner's own (not one of Orbit's measured public
/// endpoints), the refusal that keeps it. `None` when nothing is configured or it is already public.
pub(crate) fn keep_private_connection(settings: &Settings, chain: &str) -> Option<McpError> {
    let configured = settings.rpc_urls.get(chain)?.list();
    let primary = configured.first()?;
    let public = crate::onboard::rpc_choice::public_rpcs_for(chain);
    // Compared as URLs (host case, a trailing slash), not bytes.
    if public.iter().any(|p| same_endpoint(p, primary)) {
        return None;
    }
    let network = crate::kit_chain::display_name(chain);
    Some(McpError::invalid_params(
        format!(
            "Orbit already uses your own network connection for {network}, so it wasn't \
             replaced with a public one. Nothing was changed."
        ),
        Some(serde_json::json!({
            "code": "private_connection_kept",
            "chain": chain,
            "next": "Keep the owner's connection. Only when the owner explicitly asks to switch \
                     this network to the public connection, call record_rpc_profile again with \
                     replace_private: true.",
        })),
    ))
}

/// The owner words when the packages are installed by the next setup step (nothing is installing them now).
pub(crate) const PACKAGES_WAIT_FOR_SETUP: &str =
    "Orbit installs your packages when setup continues. Nothing was sent.";

/// The owner words while the setup run installs a settled selection.
pub(crate) const PACKAGES_INSTALLING: &str =
    "Orbit is preparing your packages. This takes a moment.";

/// Why a confirmed selection's packages aren't installed yet, from the last setup run's package rows
/// (`rows`, its `corridor.packages`). A failed row keeps the plain refusal (`packages_not_installed`,
/// no retry); one waiting for package access or a paid plan's access says so with its own code;
/// with no such row the setup run is about to install them: `packages_installing`, `retry: true`.
pub(crate) fn missing_packages_refusal(
    plain: &str,
    missing: &[String],
    rows: Option<&serde_json::Value>,
    running: bool,
) -> McpError {
    let row_of = |id: &str| {
        rows.and_then(serde_json::Value::as_array)
            .and_then(|r| r.iter().find(|row| row["package_id"] == id))
    };
    let any =
        |f: &dyn Fn(&serde_json::Value) -> bool| missing.iter().any(|id| row_of(id).is_some_and(f));
    if any(&|r| r["ok"] == false) {
        return McpError::invalid_params(
            crate::redact::scrub(plain),
            Some(serde_json::json!({
                "code": "packages_not_installed",
                "missing_packages": missing,
                "retry": false,
            })),
        );
    }
    if any(&|r| r["status"] == "waiting_for_package_access") {
        return McpError::invalid_params(
            "Package access for this Safe comes first; then Orbit installs your packages. Nothing was sent.",
            Some(serde_json::json!({
                "code": "package_access_needed",
                "missing_packages": missing,
                "retry": false,
                "next": "run_quick_setup names the package-access step; the owner approves it, then the run installs the packages.",
            })),
        );
    }
    if any(&|r| r["code"] == "paid_access_pending") {
        return McpError::invalid_params(
            super::package_tools::PAID_ACCESS_WAITING,
            Some(serde_json::json!({
                "code": "paid_access_pending",
                "missing_packages": missing,
                "retry": true,
            })),
        );
    }
    if !running {
        // Nothing is installing them right now; the setup step does. Not a retry of this call.
        return McpError::invalid_params(
            PACKAGES_WAIT_FOR_SETUP,
            Some(serde_json::json!({
                "code": "packages_not_installed",
                "missing_packages": missing,
                "retry": false,
                "next": "run_quick_setup installs the selected packages and prepares the owner batch; call it, then generate again.",
                "next_action": {"tool": "run_quick_setup"},
            })),
        );
    }
    McpError::invalid_params(
        PACKAGES_INSTALLING,
        Some(serde_json::json!({
            "code": "packages_installing",
            "missing_packages": missing,
            "retry": true,
            "next": "The setup run installs the selected packages now. Call again in a moment, or run_quick_setup, which installs them and prepares the owner batch.",
        })),
    )
}

/// The selected packages are installed but the setup run has not composed their permissions yet.
/// The same wait as an install, so the page keeps its preparing list.
pub(crate) fn uncomposed_permissions_refusal(missing: &[String], running: bool) -> McpError {
    missing_packages_refusal(PACKAGES_WAIT_FOR_SETUP, missing, None, running)
}

/// What `configure_safe` says about the permissions of a Safe it just connected.
const CONNECTED_NO_PERMISSIONS: &str = "none: Orbit has no permissions on this wallet, and setup \
     can't be completed for a connected wallet in this version";

/// An identification line in the answer that connects a Safe. Discovery's own words for a Safe with
/// no modules promise a setup step (the owner batch) that a connected wallet doesn't have.
fn connected_identification(line: &str) -> String {
    match line.split_once(" has NO modules enabled") {
        Some((safe, _)) => format!(
            "{safe} has no modules enabled, so Orbit's isn't there. If the user has the module's address, pass `module`: it is checked before it is saved."
        ),
        None => line.to_string(),
    }
}

/// Full addresses, as a list for a sentence.
fn full_addresses(addresses: &[Address]) -> String {
    addresses
        .iter()
        .map(|a| a.to_checksum(None))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `configure_safe`'s refusal of an address that isn't a Safe, or that couldn't be checked, on a
/// network the caller named. Nothing has been saved when this runs.
fn refuse_not_a_safe(
    outcome: &crate::safe_config::ProbeOutcome,
    safe: &str,
    chain: &str,
) -> Result<(), McpError> {
    use crate::safe_config::ProbeOutcome;
    let network = crate::kit_chain::display_name(chain);
    let (code, words) = match outcome {
        ProbeOutcome::Safe => return Ok(()),
        ProbeOutcome::NoContract => (
            "no_safe_at_address",
            format!(
                "There is no wallet at {safe} on {network}, so nothing was saved. Ask the user to check the address and the network in their Safe app. Setup can also create a new wallet for them."
            ),
        ),
        ProbeOutcome::ContractNotSafe => (
            "not_a_safe",
            format!(
                "The address {safe} on {network} isn't a Safe wallet, so nothing was saved. Ask the user to check the address and the network in their Safe app. Setup can also create a new wallet for them."
            ),
        ),
        ProbeOutcome::Unreachable(_) => (
            "safe_unreadable",
            crate::onboard::connected_safe::UNREADABLE.to_string(),
        ),
    };
    Err(McpError::invalid_params(
        words,
        Some(serde_json::json!({"code": code})),
    ))
}

/// Whether a dry run found a Safe on `chain` whose approval keys could be read.
fn connectable(
    probes: &[serde_json::Value],
    keys: &[serde_json::Value],
    reports: &[serde_json::Value],
    own_setup: &[String],
    chain: &str,
) -> bool {
    probes
        .iter()
        .any(|p| p["chain"] == chain && p["kind"] == "safe")
        && keys
            .iter()
            .any(|k| k["chain"] == chain && k["ownership"] != "not_read")
        && (own_setup.iter().any(|c| c == chain)
            || reports
                .iter()
                .any(|r| r["chain"] == chain && r["orbits_module"] == "enabled"))
}

/// `configure_safe`'s refusal of a Safe that doesn't have Orbit's module: Orbit could neither read
/// nor use it. Nothing has been saved when this runs.
fn refuse_without_orbits_module(
    on_safe: crate::safe_config::OnSafe,
    safe: &str,
    chain: &str,
) -> Result<(), McpError> {
    use crate::safe_config::OnSafe;
    let network = crate::kit_chain::display_name(chain);
    let (code, words) = match on_safe {
        OnSafe::Enabled => return Ok(()),
        OnSafe::NotThere => (
            "no_orbit_module",
            format!(
                "The wallet {safe} on {network} doesn't have Orbit's module, so Orbit can't read or use it, and nothing was saved. This version can't add the module to an existing wallet. What works today is a new wallet from setup."
            ),
        ),
        OnSafe::Several => (
            "several_modules",
            format!(
                "The wallet {safe} on {network} has more than one module that could be Orbit's, so nothing was saved. Call again with `module` set to the right one; a call with apply_config=false lists them."
            ),
        ),
        OnSafe::NotRead => (
            "module_unreadable",
            format!(
                "Orbit couldn't check whether the wallet {safe} on {network} has Orbit's module, so nothing was saved. Try again in a minute."
            ),
        ),
    };
    Err(McpError::invalid_params(
        words,
        Some(serde_json::json!({"code": code})),
    ))
}

#[tool_router(router = onboard_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ+local-files. Generate the ONBOARDING Safe Tx-Builder batch for a freshly configured safe: diff-based against current on-chain state — Safe.enableModule if not enabled, package-DECLARED initial config (manifest set-calls verbatim: feed routes etc.), addOperator (config/keystore), addGuardian (config), addRecipient (config bridge_intents). Values are NEVER invented: anything missing with no config/package source (inferred feed routes, swapper targets, loss-cap bps) is omitted WITH a note. Idempotent — everything already set returns nothing_to_do. Write builds SIMULATE the batch on a fork as the Safe (a reverting call REFUSES the artifact; the covered verify_setup checks must pass on the forked post-state). Follow the answer's `next` and `delivery`: where the Safe app queue is used (Base by default), send it with propose_onboarding_batch and give the owner no file; only for owner_export attach the file for the owner to import. Orbit signs nothing."
    )]
    pub(crate) async fn generate_onboarding_batch(
        &self,
        Parameters(args): Parameters<GenerateOnboardingBatchArgs>,
    ) -> Result<CallToolResult, McpError> {
        // Settings saved after the approval was prepared make the prepared one stale. While the first setup
        // has not run, Orbit prepares a new one from the saved settings, once, and builds again.
        let again = GenerateOnboardingBatchArgs {
            machine: args.machine.clone(),
            accept_suspect_routes: args.accept_suspect_routes,
            bridge_loss_cap_bps: args.bridge_loss_cap_bps.clone(),
        };
        let first = self.generate_onboarding_batch_once(args).await;
        #[cfg(feature = "write")]
        if let Err(e) = &first
            && crate::settings_consent::is_changed_after_compose(e.data.as_ref())
            && let Ok((machine, _)) = self.resolve_machine(again.machine.clone())
        {
            // Only a batch that never left this Orbit (not sent to the Safe app, not downloaded, not signed) is
            // replaced, as is a batch the Safe app rejected, which can never run.
            let nonce = self.waiting_setup_batch_nonce(&machine).await;
            self.waiting_setup_batch_untouched(&machine, nonce)?;
            if self.prepare_first_setup_again(&machine).await {
                return self.generate_onboarding_batch_once(again).await;
            }
        }
        #[cfg(not(feature = "write"))]
        let _ = again;
        first
    }

    /// A NEW first setup review also shows the protection Orbit turns on once it executes
    /// (`protection_disclosure`), saved against this batch's digest and inside the saved review, so a
    /// regenerated review is byte-identical. An earlier review never gets one added. Showing it is not
    /// consent: only the owner's acknowledgement on the owner page counts.
    #[cfg(feature = "write")]
    async fn with_protection_disclosure(&self, machine: &str, response: String) -> String {
        let Ok(mut body) = serde_json::from_str::<serde_json::Value>(&response) else {
            return response;
        };
        let Some(digest) = body["reviewed_batch"]["safe_tx_hash"]
            .as_str()
            .and_then(|h| h.parse::<alloy::primitives::B256>().ok())
        else {
            return response;
        };
        let first_setup = self
            .machine_cfg(machine)
            .is_ok_and(|cfg| !self.first_setup_complete(machine, &cfg));
        if !first_setup {
            return response;
        }
        let create = !self.reviewed_artifact_exists(machine, digest);
        let disclosure = self
            .disclose_protection_for_setup(machine, digest, create)
            .await;
        // Nothing to show (or an earlier review without one): the review stays exactly as it was.
        let Some(mut disclosure) = disclosure else {
            return response;
        };
        // Only the owner page's acknowledgement makes protection automatic, and chat has none, so a chat
        // answer never promises it: it says what chat actually does (one approval asked after setup).
        if crate::onboard::surface::load(&self.settings().state_dir())
            == Some(crate::onboard::surface::Surface::Chat)
        {
            chat_protection_words(&mut disclosure);
        }
        body["protection_disclosure"] = disclosure;
        serde_json::to_string(&body).unwrap_or(response)
    }

    async fn generate_onboarding_batch_once(
        &self,
        args: GenerateOnboardingBatchArgs,
    ) -> Result<CallToolResult, McpError> {
        // No first-setup step runs before the access code.
        crate::access_code::gate(&self.settings())?;
        #[cfg(feature = "write")]
        let pipeline = self.pipeline();
        #[cfg(feature = "write")]
        let _selection_guard = pipeline.send_lock.lock().await;
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        // Limits that name this Safe come first.
        #[cfg(feature = "write")]
        self.refuse_setup_before_limits_cover(&machine)?;
        let settings = self.settings();
        let cfg = self.machine_cfg(&machine)?;
        // A placeholder module builds `enableModule(0x0…0)`, which the fork rehearsal rejects with the
        // Safe's own "GS101" and no cause named. Refuse before building.
        if cfg.module == alloy::primitives::Address::ZERO {
            return Err(McpError::invalid_params(
                format!(
                    "`{machine}` has no module address yet ([safes.{machine}].module is the zero-address placeholder) — the onboarding batch enables THAT module on the Safe, so it cannot be built. Set it with `orbit-mcp discover-module` once the module is enabled"
                ),
                None,
            ));
        }
        // A module planned from an implementation Makina has since replaced is planned again here, when its step never ran.
        let cfg = self.replan_module_if_updated(&machine, cfg).await?;
        // Setup already ran and its permission update waits.
        #[cfg(feature = "write")]
        self.refuse_setup_batch_while_update_waits(&machine)?;
        let providers = self.providers();
        let libs = self.library_map(&machine)?;
        let lib = libs.get(machine.as_str()).ok_or_else(|| {
            McpError::invalid_params(
                format!(
                    "no rootfile loaded for `{machine}` — onboarding needs the instruction library"
                ),
                None,
            )
        })?;
        let installed =
            self.inner.packages.list(&machine).map_err(|e| {
                McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
            })?;
        let plan = crate::onboard::setup_plan::resolve(&settings.state_dir(), &cfg.chain)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let owner_export = plan.as_ref().is_some_and(|plan| {
            plan.proposal_transport == crate::onboard::setup_plan::ProposalTransport::OwnerExport
        });
        let readiness = self.onboarding_package_readiness(&machine)?;
        if let Some(error) = readiness.error {
            // A settled selection whose packages the setup run is about to install is a short wait, said as
            // one; a real failure keeps the plain refusal.
            if readiness.only_needs_install {
                let store = crate::onboard::quick_setup::Store::new(
                    settings.state_dir().join("quick-setup"),
                );
                let last = std::fs::read(store.last_result_path(&cfg.chain))
                    .ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
                // "Installing" only while a setup run is live.
                let running = matches!(
                    crate::onboard::progress::read(&store, &cfg.chain),
                    crate::onboard::progress::Running::Live(_)
                );
                return Err(missing_packages_refusal(
                    &error,
                    &readiness.missing_packages,
                    last.as_ref().map(|v| &v["result"]["corridor"]["packages"]),
                    running,
                ));
            }
            return Err(McpError::invalid_params(crate::redact::scrub(&error), None));
        }
        // The packages that speak for this setup. Unrooted: exactly the recorded selection, so the first
        // batch carries its declared feeds and nothing unselected.
        let declaring = crate::packages::setup_scoped(
            &installed,
            plan.as_ref().map(|p| p.package_ids.as_slice()),
            cfg.rootfile.is_some(),
        );
        let mut reqs = crate::setup::requirements::derive(
            &machine,
            &cfg,
            lib,
            &settings,
            self.signer_operator(),
        );
        // Which of each package's bridge sections this module uses (for a
        // module not created yet, its factory's registry).
        let registry =
            crate::bridges::selection::BridgeScope::for_machine(&providers, &cfg, &declaring).await;
        if let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) {
            let installed = &declaring;
            let scope = crate::setup::requirements::intended_tokens(
                crate::instructions::feed_required_tokens(lib.iter()),
                installed,
                chain_id,
                &registry,
            );
            reqs.extend(crate::setup::requirements::derive_declared(
                chain_id,
                installed,
                Some(&scope),
                &registry,
            ));
            crate::setup::requirements::drop_inferred_routes_that_are_declared(&mut reqs);
            let recipients = crate::setup::requirements::derive_bridge_recipients(
                &cfg, &settings, installed, chain_id, &reqs, &registry,
            );
            reqs.extend(recipients);
        }
        let checks = crate::setup::probe::run_checks_rereading_unread(
            &providers, &settings, &machine, &cfg, lib, &reqs,
        )
        .await;
        let suspect_labels: std::collections::BTreeSet<String> = checks
            .iter()
            .filter(|c| {
                c.fix
                    .as_ref()
                    .is_some_and(|f| f.params.get("suspect_route").is_some())
            })
            .map(|c| c.requirement.clone())
            .collect();
        let pairs: Vec<(
            crate::setup::requirements::Requirement,
            crate::setup::CheckStatus,
        )> = reqs
            .into_iter()
            .zip(checks.iter().map(|c| c.status))
            .collect();

        // Module enablement on the Safe (None = unreadable, disclosed).
        let module_enabled = match providers.get(&cfg.chain) {
            Ok(provider) => crate::chain::module::ISafe::new(cfg.safe, provider)
                .isModuleEnabled(cfg.module)
                .call()
                .await
                .ok(),
            Err(_) => None,
        };
        // The on-chain root (None = unreadable) and the newest COMPOSED root for this safe (None = no
        // composition yet); the batch never installs a root nobody composed. A module the batch will
        // create has no code yet, which is root zero (see `fetch_onchain_root`); a failed read stays None.
        let onchain_root = match providers.get(&cfg.chain) {
            Ok(provider) => crate::instructions::verify::fetch_onchain_root(provider, cfg.module)
                .await
                .ok(),
            Err(_) => None,
        };
        let composed = crate::onboard::latest_composed_root(&settings.state_dir(), &machine).await;
        let composed_root = composed.as_ref().map(|(_, r)| *r);
        // Settings edited after compose refuse; the next compose carries them.
        let settings_snapshot =
            self.batch_settings_snapshot(&machine, &cfg, onchain_root, composed_root)?;
        let selection = plan.clone();
        if cfg.rootfile.is_none()
            && let Some(setup_plan) = &plan
            && setup_plan.package_ids.iter().any(|id| {
                matches!(
                    id.as_str(),
                    "dialectic/erc20-transfers" | "dialectic/gas-top-up"
                )
            })
        {
            let root = composed_root.ok_or_else(|| {
                let store = crate::onboard::quick_setup::Store::new(
                    settings.state_dir().join("quick-setup"),
                );
                let running = matches!(
                    crate::onboard::progress::read(&store, &cfg.chain),
                    crate::onboard::progress::Running::Live(_)
                );
                let missing: Vec<String> = setup_plan
                    .package_ids
                    .iter()
                    .filter(|id| {
                        matches!(
                            id.as_str(),
                            "dialectic/erc20-transfers" | "dialectic/gas-top-up"
                        )
                    })
                    .cloned()
                    .collect();
                uncomposed_permissions_refusal(&missing, running)
            })?;
            let preimage = crate::compose::load_caliber_for_root(&settings.state_dir(), &machine, &format!("{root:?}"))
                .ok_or_else(|| McpError::invalid_params("The initial root has no stored permission preimage. Recompose the selected packages.", None))?;
            crate::onboard::initial_permissions::validate(
                &settings.state_dir(),
                &cfg.chain,
                setup_plan,
                &preimage.doc,
                cfg.safe,
                cfg.read_operator(self.signer_operator()),
                crate::settings::guardian_address_for(&cfg, &settings.state_dir())
                    .map(|g| g.address),
            )
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        }
        let overrides = args.bridge_loss_cap_bps.clone().unwrap_or_default();
        // The module this Safe's own createModuleFree creates, read live, and whether anything is there.
        // Only that address, empty, may be created and enabled by the batch.
        let module_prediction = self.module_prediction_if_missing(&cfg, &pairs).await;
        // The route is the one for the source this Safe's module would be created with (its recorded
        // one, or the chain's current one).
        let creation_route = match self.providers().get(&cfg.chain) {
            Ok(p) => match (crate::chain::chain_id_for(&cfg.chain), &module_prediction) {
                (
                    Some(id),
                    crate::onboard::setup_batch::ModulePrediction::Read { creation, .. },
                ) => {
                    crate::chain::module_factory::read_creation_route_for(
                        p,
                        id,
                        &creation.source,
                        None,
                    )
                    .await
                }
                (Some(id), _) => crate::chain::module_factory::read_creation_route(p, id).await,
                (None, _) => crate::chain::module_factory::CreationRoute::Unasked(format!(
                    "unknown chain `{}`",
                    cfg.chain
                )),
            },
            Err(e) => crate::chain::module_factory::CreationRoute::Unasked(format!(
                "no provider for {}: {e}",
                cfg.chain
            )),
        };
        let plan = crate::onboard::plan_calls(
            &machine,
            &cfg,
            module_enabled,
            onchain_root,
            composed_root,
            &pairs,
            &suspect_labels,
            args.accept_suspect_routes.unwrap_or(false),
            &crate::chain::chain_id_for(&cfg.chain)
                .map(|id| crate::packages::suggested_loss_caps(&declaring, id, &registry))
                .unwrap_or_default(),
            &overrides,
            &Self::current_bridge_caps(&providers, &cfg, overrides.keys().copied()).await,
            &creation_route,
            &module_prediction,
        );
        if let Some(refusal) = &plan.module_refusal {
            return Err(McpError::invalid_params(
                refusal.clone(),
                Some(plan.refusal_data(crate::indexer::event_sync::is_failed_connection)),
            ));
        }
        // On an OrbitProvider Safe, enableModule only for the module this same batch creates.
        let enables_module = plan.calls.iter().any(|c| c.sig == "enableModule(address)");
        if let Some(refusal) = crate::onboard::setup_batch::orphan_enable_refusal(
            enables_module && self.enable_only_with_creation(&cfg).await,
            &plan.calls,
            &module_prediction,
        ) {
            return Err(McpError::invalid_params(
                refusal,
                Some(serde_json::json!({"code": "module_occupied"})),
            ));
        }
        if let Some(e) = super::aggregator_conflict_refusal(&plan.aggregator_conflicts) {
            return Err(e);
        }
        // No bridge recipient this batch allows is one of Orbit's own wallets.
        super::cooldown_tools::refuse_held_bridge_calls(
            &settings,
            self.signer_operator(),
            &plan.calls,
            cfg.module,
        )?;
        // An unread wait stops here, before anything is written.
        if plan.cooldown_unreadable {
            return Err(super::cooldown_tools::unreadable_refusal(&cfg.chain));
        }
        // The owner chooses the module wait before this batch exists, even when it would be the only
        // thing left to set.
        if plan.cooldown_choice_needed && plan.calls.is_empty() {
            return Err(super::cooldown_tools::choice_refusal(&cfg.chain));
        }
        if plan.calls.is_empty() {
            return Ok(CallToolResult::success(vec![Content::text(Self::stamped(
                &serde_json::json!({
                    "nothing_to_do": plan.nothing_to_do,
                    "detail": if plan.nothing_to_do {
                        "every sourced onboarding requirement is already satisfied on-chain"
                    } else {
                        "no batchable calls — but the setup is NOT proven complete; see notes (unverified checks and/or gaps with no config/package source)"
                    },
                    "notes": plan.notes,
                    "requirements_dropped": plan.dropped,
                    "next": "verify_setup(machine) for the full readiness picture",
                }),
                &machine,
                machine_source,
            ))]));
        }
        let chain_id = crate::chain::chain_id_for(&cfg.chain).ok_or_else(|| {
            McpError::invalid_params(format!("unknown chain `{}`", cfg.chain), None)
        })?;
        // A batch that enables the module and sets config but installs NO instruction root leaves a
        // half-provisioned Safe. When the on-chain root is zero (installation pending) and no composed
        // rootfile exists, a blocked compose must refuse rather than hand over the batch.
        let installs_root = plan
            .calls
            .iter()
            .any(|c| c.sig == "setAllowedInstrRoot(bytes32)");
        if let Some(selection) = &selection
            && let Some(message) = first_root_outside_selection(
                &settings.state_dir(),
                &machine,
                installs_root && onchain_root == Some(alloy::primitives::B256::ZERO),
                Some(selection),
                composed_root,
            )
        {
            return Err(first_root_refusal(message, &machine, selection));
        }
        if !installs_root
            && onchain_root == Some(alloy::primitives::B256::ZERO)
            && composed_root.is_none()
        {
            match crate::onboard::latest_compose_attempt(&settings.state_dir(), &machine) {
                crate::onboard::ComposeAttempt::Blocked => {
                    return Err(McpError::invalid_params(
                        format!(
                            "REFUSED: this batch would install NO instruction root (the on-chain \
                             root is zero) and the last compose_root run for `{machine}` was \
                             BLOCKED — executing it would leave a half-provisioned Safe: module \
                             enabled, config set, nothing governed, and no root to install next. \
                             Resolve the compose refusal first (its rejected artifact names the \
                             reason), then re-run generate_onboarding_batch so \
                             setAllowedInstrRoot rides this batch as its final call"
                        ),
                        None,
                    ));
                }
                crate::onboard::ComposeAttempt::Composed => {
                    return Err(McpError::invalid_params(
                        format!(
                            "REFUSED: a composed rootfile exists for `{machine}` but could not be \
                             loaded, so this batch would install NO instruction root (the \
                             on-chain root is zero) — executing it would leave a half-provisioned \
                             Safe. Re-run compose_root to produce a loadable rootfile, then \
                             re-generate"
                        ),
                        None,
                    ));
                }
                // Compose was never run: deliverable, but only with the gap stated at the TOP of the result.
                // The last composition was configuration-only on purpose: there is nothing to root, and older
                // rootfiles are superseded.
                crate::onboard::ComposeAttempt::NeverRun
                | crate::onboard::ComposeAttempt::ConfigurationOnly => {}
            }
        }
        // After the refusals that say what else must change first, and before anything is written.
        if let Some(e) = super::cooldown_tools::stop(&plan, &cfg.chain) {
            return Err(e);
        }
        // The chosen wait joins the settings this signature approves: recorded for the root it installs,
        // or shown on its own for a configuration-only batch.
        let settings_snapshot = if installs_root {
            super::cooldown_tools::with_settings(
                &settings.state_dir(),
                &machine,
                &cfg.chain,
                settings_snapshot,
                &plan.calls,
                cfg.module,
                composed_root,
            )?
        } else {
            super::cooldown_tools::configuration_only_settings(
                &settings.state_dir(),
                &cfg.chain,
                &plan.calls,
                cfg.module,
            )?
        };
        let now_ms = chrono::Utc::now().timestamp_millis() as u64;
        let (batch, call_summary) = crate::owner_tx::build_batch(
            &format!("makina-onboard-{machine}"),
            &format!(
                "Onboarding batch for safe `{machine}`: enable + initial permissions/config. {}{}",
                crate::compose::FUNDS_NEVER_MOVE_COMPOSE,
                super::settings_review::description_lines(settings_snapshot.as_ref())
            ),
            chain_id,
            cfg.safe,
            now_ms,
            &plan.calls,
        )
        .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;

        // Write builds prove the batch as the Safe; the covered checks must pass on the forked post-state.
        #[cfg(feature = "write")]
        let sim: serde_json::Value = {
            use crate::owner_tx::sim::{ApplyFailure, SafeForkSession};
            let pipeline = self.pipeline();
            match SafeForkSession::acquire(&settings, &pipeline.forks, &cfg.chain, cfg.safe).await {
                Err(reason) => serde_json::json!(format!(
                    "NOT verified (simulation unavailable: {reason}) — the batch was not proven executable; verify each call on-chain after signing"
                )),
                Ok(session) => {
                    // The fork must hold the Safe this batch is for. A fork behind the network applies the batch to
                    // nothing, and its post-state then reads as a module with no code, no feeds and a zero root: a
                    // typed, retryable stop, not a failed check.
                    if fork_lacks_the_safe(&settings, &cfg.chain, session.url(), cfg.safe).await {
                        session.teardown().await;
                        return Err(simulation_not_ready_refusal());
                    }
                    match session.apply(&batch, 0).await {
                        Err(ApplyFailure::Reverted {
                            call_index,
                            call,
                            decoded,
                        }) => {
                            session.teardown().await;
                            return Err(McpError::invalid_params(
                                format!(
                                    "generation FAILED — onboarding call #{call_index} ({call}) reverts on a fork of current state: {decoded}. The batch is not delivered; investigate before touching the Safe"
                                ),
                                None,
                            ));
                        }
                        Err(ApplyFailure::Infra(reason)) => {
                            session.teardown().await;
                            serde_json::json!(format!(
                                "NOT verified (simulation infra failure: {reason}) — verify each call on-chain after signing"
                            ))
                        }
                        Ok(calls_executed) => {
                            let mut forked = settings.clone();
                            forked.rpc_urls.insert(
                                cfg.chain.clone(),
                                crate::settings::Endpoints::One(session.url().to_string()),
                            );
                            let mut still: Vec<String> = Vec::new();
                            let mut passed = 0usize;
                            let creates_module = plan
                                .calls
                                .iter()
                                .any(|c| crate::onboard::setup_batch::is_module_creation(&c.sig));
                            let mut module_absent_after = false;
                            match crate::chain::Providers::from_settings(&forked).await {
                                Err(e) => still.push(format!("fork provider bundle: {e}")),
                                Ok(fork_providers) => {
                                    // When THIS batch installs the composed root, the loaded (pre-install, often placeholder)
                                    // library is the wrong post-state expectation; recheck against the composed one.
                                    let composed_lib = if installs_root {
                                        match composed.as_ref() {
                                        Some((p, _)) => {
                                            crate::instructions::library::InstructionLibrary::load(
                                                &crate::settings::RootfileSource::Local(p.clone()),
                                            )
                                            .await
                                            .ok()
                                        }
                                        None => None,
                                    }
                                    } else {
                                        None
                                    };
                                    let recheck_lib = composed_lib.as_ref().unwrap_or(lib);
                                    if creates_module && let Ok(p) = fork_providers.get(&cfg.chain)
                                    {
                                        module_absent_after =
                                            alloy::providers::Provider::get_code_at(p, cfg.module)
                                                .await
                                                .is_ok_and(|code| code.is_empty());
                                    }
                                    let rechecks = crate::setup::probe::run_checks(
                                        &fork_providers,
                                        &forked,
                                        &machine,
                                        &cfg,
                                        recheck_lib,
                                        &plan.covered,
                                    )
                                    .await;
                                    for c in &rechecks {
                                        match c.status {
                                            crate::setup::CheckStatus::Ok => passed += 1,
                                            _ => still
                                                .push(format!("{}: {}", c.requirement, c.detail)),
                                        }
                                    }
                                    if module_enabled == Some(false) {
                                        match fork_providers.get(&cfg.chain) {
                                        Ok(p) => match crate::chain::module::ISafe::new(cfg.safe, p)
                                            .isModuleEnabled(cfg.module)
                                            .call()
                                            .await
                                        {
                                            Ok(true) => passed += 1,
                                            Ok(false) => still.push(
                                                "module still NOT enabled on the Safe after the batch".into(),
                                            ),
                                            Err(e) => still.push(format!("isModuleEnabled recheck: {e}")),
                                        },
                                        Err(e) => still.push(format!("fork provider: {e}")),
                                    }
                                    }
                                }
                            }
                            session.teardown().await;
                            if still.is_empty() {
                                // State the denominator: "every covered check passes" is also true of a batch that covers none.
                                // It is a verdict on the batch, never on the safe.
                                let covered_total =
                                    plan.covered.len() + usize::from(module_enabled == Some(false));
                                let unresolved = pairs
                                    .iter()
                                    .filter(|(r, s)| {
                                        *s != crate::setup::CheckStatus::Ok
                                            && !plan.covered.contains(r)
                                    })
                                    .count();
                                serde_json::json!(crate::onboard::batch_sim_verdict(
                                    calls_executed,
                                    passed,
                                    covered_total,
                                    unresolved
                                ))
                            } else if creates_module && module_absent_after {
                                // The batch creates the module, and the simulated world has none at its address: the simulation,
                                // not the batch, is what failed.
                                return Err(simulation_not_ready_refusal());
                            } else {
                                return Err(McpError::invalid_params(
                                    format!(
                                        "generation REFUSED — the batch executes but the post-state still fails its own checks (a batch that doesn't onboard is not delivered): {}",
                                        still.join("; ")
                                    ),
                                    Some(serde_json::json!({"code": "post_state_checks_failed"})),
                                ));
                            }
                        }
                    }
                }
            }
        };
        #[cfg(not(feature = "write"))]
        let sim: serde_json::Value = serde_json::json!(crate::owner_tx::NOT_SIMULATED_READONLY);
        // A batch that creates the module is delivered only when the fork proved it (the module created,
        // enabled and configured at the predicted address).
        if plan
            .calls
            .iter()
            .any(|c| crate::onboard::setup_batch::is_module_creation(&c.sig))
            && sim.as_str().is_some_and(|v| v.starts_with("NOT"))
        {
            return Err(simulation_unavailable_refusal(sim));
        }
        // Never hand over a batch whose module creation would land somewhere other than the address it
        // enables. The implementation is re-read after the simulation, right before the batch leaves Orbit.
        // OrbitProvider creations only; the Makina factory's handover is unchanged.
        if let Some(creation) =
            crate::onboard::setup_batch::handover_landing_check(&plan.calls, &module_prediction)
        {
            let creation = &creation;
            let landing_providers = self.providers();
            let p = landing_providers.get(&cfg.chain).map_err(|e| {
                McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
            })?;
            crate::onboard::quick_setup::module_creation_still_lands(
                p, creation, cfg.safe, cfg.module,
            )
            .await
            .map_err(|why| {
                let code = if why == crate::chain::module_factory::MODULE_UPDATED {
                    "module_updated"
                } else {
                    "module_creation_unverified"
                };
                module_step_refusal(&why, code)
            })?;
        }

        #[cfg(feature = "write")]
        let reviewed_batch = if installs_root && let Some((path, root)) = composed.as_ref() {
            self.bind_initial_setup_batch(
                &machine,
                path,
                *root,
                &serde_json::to_value(&batch).map_err(|e| {
                    McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                })?,
                false,
            )
            .await
            .map_err(cut_read_says_retry)?
        } else {
            serde_json::Value::Null
        };
        #[cfg(not(feature = "write"))]
        let reviewed_batch = serde_json::Value::Null;
        // The Safe nonce this batch is bound to, beside its hash.
        #[cfg(feature = "write")]
        let safe_nonce = self.reviewed_safe_nonce(&machine, &reviewed_batch);
        #[cfg(not(feature = "write"))]
        let safe_nonce: Option<u64> = None;
        // Root-installation status at the top level, machine-readable: a batch that installs no root does
        // not make the Safe operable.
        let root_pending = onchain_root == Some(alloy::primitives::B256::ZERO) && !installs_root;
        // The Safe already has permissions and this batch carries no root, so it is configuration only;
        // say whether compose_root's reviewed update is the batch the owner should get instead. Only once
        // the first setup is complete (Orbit's setup record, not the config alone); before that a non-zero
        // root is the first setup's own batch, which run_quick_setup still activates.
        let rooted = self.first_setup_complete(&machine, &cfg)
            && onchain_root.is_some_and(|r| r != alloy::primitives::B256::ZERO)
            && !installs_root;
        #[cfg(feature = "write")]
        let update_pending = rooted && self.root_update_pending(&machine);
        #[cfg(not(feature = "write"))]
        let update_pending = false;
        // The owner-target consent section for the root this batch installs (from the persisted caliber).
        // Null when the root has no owner leaves; a field that appears means money can leave the Safe.
        let review = self.owner_target_review(&machine);
        // Snapshot the actual planner and root preimage inside the immutable review, so later package
        // selections cannot relabel this transaction. Every selected package the batch grants, not only the required.
        let review_packages = crate::onboard::review::review_packages(
            &installed,
            &declaring,
            &readiness.required_package_ids,
        );
        let review_permissions = if installs_root {
            composed_root
                .and_then(|root| {
                    crate::compose::load_caliber_for_root(
                        &settings.state_dir(),
                        &machine,
                        &format!("{root:?}"),
                    )
                })
                .map(|preimage| preimage.doc.positions)
        } else {
            None
        };
        let mut effect_review = crate::onboard::review::effects(
            &plan.calls,
            review_packages,
            review_permissions,
            cfg.read_operator(self.signer_operator()),
            crate::settings::guardian_address_for(&cfg, &settings.state_dir()).map(|g| g.address),
            cfg.module,
        );
        // DIA-3421: the review says where the protection wallet is kept (this computer by default).
        effect_review["guardian_kept"] =
            serde_json::json!(crate::settings::guardian_kept(&cfg, &settings.state_dir()));
        // A batch that installs no root is complete, not a gap, when every installed package declares no
        // positions on this chain (feed routes, swapper targets and bridge settings only).
        let nothing_to_root = crate::packages::configuration_only(&declaring, chain_id);
        let response = Self::stamped(
            &serde_json::json!({
                "tx_builder_json": batch,
                "reviewed_batch": reviewed_batch,
                "safe_nonce": safe_nonce,
                "primary_action": {
                    "label":"Review and execute setup",
                    "url":if owner_export { crate::kit_chain::safe_builder_url(&cfg.chain,cfg.safe) } else { crate::kit_chain::safe_queue_url(&cfg.chain,cfg.safe) },
                    "owner_export_url":crate::kit_chain::safe_builder_url(&cfg.chain,cfg.safe),
                    "navigation":"Open this Safe, choose New Transaction → Transaction Builder and import the attached JSON. Review the exact calls, then sign and execute once.",
                    "completion":"get_onboarding_status must verify the exact owner transaction and active root; importing or signing alone does not complete setup."
                },
                "contracts": {"safe":crate::kit_chain::contract_url(&cfg.chain,cfg.safe),"module":crate::kit_chain::contract_url(&cfg.chain,cfg.module)},
                "review": review,
                "effect_review": effect_review,
                // The settings the owner approves by signing this batch.
                "settings_review": self.settings_review_for(&machine, &reviewed_batch, settings_snapshot.as_ref()),
                "calls": call_summary,
                "installs_root": installs_root,
                "nothing_to_root": nothing_to_root,
                "omitted": plan.notes,
                "requirements_dropped": plan.dropped,
                "sim": sim,
                "simulation_retry": if !reviewed_batch.is_null() && sim.as_str().is_some_and(|value| value.starts_with("NOT verified")) {
                    serde_json::json!({"tool":"simulate_reviewed_setup","arguments":reviewed_batch,
                        "next":"Fix the network connection or simulator, then retry the exact saved batch. Do not regenerate or replace this review."})
                } else { serde_json::Value::Null },
                // Why it was not test-run and what to do.
                "simulation_unverified": sim.as_str().and_then(crate::onboard::review::sim_unverified),
                "funds_note": crate::compose::FUNDS_NEVER_MOVE_COMPOSE,
                "delivery": super::settings_review::delivery_with_relay(if owner_export { "ATTACH the tx_builder_json in chat and relay the sim verdict verbatim — the OWNER imports it into the Safe Tx Builder; local file paths are not a delivery mechanism" } else { "Relay the sim verdict verbatim; the batch reaches the OWNER through their Safe app queue (see next), and tx_builder_json is the fallback file only when an answer says so; local file paths are not a delivery mechanism" }, settings_snapshot.as_ref()),
                "next": if root_pending && nothing_to_root {
                    format!("this batch installs NO instruction root, and that is COMPLETE for what is installed: every installed package declares no positions on this chain — configuration only (feed routes, swapper targets, bridge settings). After execution the module is enabled and configured and governs nothing, and the agent is authorised for nothing, until a package WITH positions on this chain is installed and composed. {} When the user says it is executed, `get_onboarding_status`.", crate::onboard::root_update::first_setup_handoff(owner_export))
                } else if root_pending {
                    match crate::onboard::latest_compose_attempt(&settings.state_dir(), &machine) {
                        crate::onboard::ComposeAttempt::NeverRun => {
                            crate::onboard::corridor::rootless_starter_next().to_owned()
                        }
                        _ => {
                            format!("this batch installs NO instruction root (installs_root=false) and the on-chain root is zero — the Safe is NOT operable after it executes. Now `compose_root`, then `generate_onboarding_batch` again so setAllowedInstrRoot rides the next batch. For that batch: {} When the user says it is executed, `get_onboarding_status`, then `run_quick_setup` to activate the root.", crate::onboard::root_update::first_setup_handoff(owner_export))
                        }
                    }
                } else if rooted {
                    // A Safe that already has permissions; nothing here for run_quick_setup to activate.
                    crate::onboard::root_update::generate_next_rooted(update_pending).to_owned()
                } else {
                    crate::onboard::root_update::first_setup_generate_next(owner_export)
                },
            }),
            &machine,
            machine_source,
        );
        #[cfg(feature = "write")]
        let response = self.with_protection_disclosure(&machine, response).await;
        #[cfg(feature = "write")]
        self.save_reviewed_setup_artifact(&machine, &response)?;
        Ok(CallToolResult::success(vec![Content::text(response)]))
    }

    /// The plan a first setup records when the owner takes the defaults in chat: the owner page's
    /// first-visit selection ([`crate::onboard::setup_plan::first_setup_defaults`]) over the same catalog,
    /// so every free package the page turns on is recorded too. An unreadable catalog keeps the chain's
    /// required packages; `None` where the network has no default (HyperEVM needs an explicit plan).
    /// That plan, with whether the catalog was read: `false` means the plan
    /// holds only the required packages and the full defaults are not known yet (before the access
    /// key exists the catalog can't be read).
    pub(crate) async fn first_setup_default_plan_known(
        &self,
        settings: &Settings,
        chain: &str,
    ) -> Option<(crate::onboard::setup_plan::SetupPlan, bool)> {
        let mut plan = crate::onboard::setup_plan::default_for_chain(chain)?;
        let known = match self.first_setup_catalog_defaults(settings, chain).await {
            Some(ids) => {
                plan.package_ids = ids;
                true
            }
            None => false,
        };
        Some((plan, known))
    }

    /// The page's first-visit defaults for `chain`, from the catalog; `None` when the catalog can't be
    /// read or the network has no default.
    pub(crate) async fn first_setup_catalog_defaults(
        &self,
        settings: &Settings,
        chain: &str,
    ) -> Option<Vec<String>> {
        crate::onboard::setup_plan::default_for_chain(chain)?;
        let chain_id = crate::kit_chain::network_by_key(chain)?.chain_id;
        let cat = self.fetch_catalog(settings).await.ok()?;
        let rows: Vec<(String, Vec<u64>, Option<String>)> = cat
            .packages
            .iter()
            .map(|m| {
                (
                    m.package_id.clone(),
                    m.chain_ids(),
                    crate::packages::declared_min_tier(m),
                )
            })
            .collect();
        let offered: Vec<_> = rows
            .iter()
            .map(
                |(id, chains, tier)| crate::onboard::setup_plan::OfferedPackage {
                    package_id: id,
                    chains,
                    min_tier: tier.as_deref(),
                },
            )
            .collect();
        let state = settings.state_dir();
        let tier =
            crate::access_code::stored_code(&state).and(crate::access_code::load(&state).perk_tier);
        Some(crate::onboard::setup_plan::first_setup_defaults(
            chain_id,
            &offered,
            &cat.unpinned,
            tier.as_deref(),
        ))
    }

    /// The installed packages of the Safe a network is being added from; empty for a first setup or an
    /// unreadable registry.
    fn add_network_source_packages(
        &self,
        settings: &Settings,
        chain: &str,
        scope: Option<&crate::onboard::setup_scope::Scope>,
    ) -> Vec<crate::packages::registry::InstalledPackage> {
        let target = crate::kit_chain::canonicalize(chain);
        crate::onboard::add_chain_context::source_name(
            settings,
            &target,
            scope.and_then(|s| s.source_safe.as_deref()),
        )
        .ok()
        .flatten()
        .and_then(|name| self.inner.packages.list(&name).ok())
        .unwrap_or_default()
    }

    async fn add_network_source_wait(
        &self,
        settings: &Settings,
        chain: &str,
        scope: Option<&crate::onboard::setup_scope::Scope>,
    ) -> Option<(u64, crate::setup::cooldowns::CopiedFrom)> {
        let target = crate::kit_chain::canonicalize(chain);
        if crate::setup::cooldowns::chosen_seconds(&settings.state_dir(), chain).is_some()
            || settings.machines.iter().any(|(name, m)| {
                crate::kit_chain::canonicalize(&m.chain) == target
                    && crate::onboard::setup_scope::counts_as_set_up(settings, m)
                    && self.first_setup_complete(name, m)
            })
        {
            return None;
        }
        let name = crate::onboard::add_chain_context::source_name(
            settings,
            &target,
            scope.and_then(|s| s.source_safe.as_deref()),
        )
        .ok()
        .flatten()?;
        let cfg = settings.machines.get(&name)?;
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).ok()?;
        let seconds = super::cooldown_tools::source_wait(provider, cfg.module).await?;
        let chain = crate::kit_chain::canonicalize(&cfg.chain);
        Some((
            seconds,
            crate::setup::cooldowns::CopiedFrom { safe: name, chain },
        ))
    }

    /// While `machine`'s setup goes on without a saved wait: the wait of the Safe its network is added
    /// from is read again. Nothing for a wallet that isn't added from another one.
    async fn copy_source_wait_later(&self, settings: &Settings, machine: &str, chain: &str) {
        let Some(chain_id) = crate::chain::chain_id_for(chain) else {
            return;
        };
        if crate::setup::cooldowns::load(&settings.state_dir(), chain_id).is_some() {
            return;
        }
        let Some((name, source)) =
            crate::onboard::setup_scope::resume_for_configured(settings, machine)
                .ok()
                .flatten()
                .and_then(|id| settings.machines.get_key_value(&id.source_safe?))
        else {
            return;
        };
        let providers = self.providers();
        if let Ok(provider) = providers.get(&source.chain) {
            let state = settings.state_dir();
            let from = crate::setup::cooldowns::CopiedFrom {
                safe: name.clone(),
                chain: crate::kit_chain::canonicalize(&source.chain),
            };
            super::cooldown_tools::copy_wait_later(&state, chain_id, provider, source.module, from)
                .await;
        }
    }

    /// `{active, uncovered}`: `uncovered` is true when signed limits are active and no configured Safe
    /// on `chain` is named in them (`same_safe`), including before the new Safe exists.
    #[cfg(feature = "write")]
    fn add_chain_mandate_fact(&self, settings: &Settings, chain: &str) -> serde_json::Value {
        let Some(active) = self.pipeline().mandates.active_global() else {
            return serde_json::json!({"active": false, "uncovered": false});
        };
        let target = crate::kit_chain::canonicalize(chain);
        let named = settings.machines.iter().any(|(name, m)| {
            m.safe != Address::ZERO
                && crate::kit_chain::canonicalize(&m.chain) == target
                && active
                    .mandate
                    .safes
                    .iter()
                    .any(|s| crate::onboard::add_chain::same_safe(s, name))
        });
        serde_json::json!({"active": true, "uncovered": !named})
    }

    /// On add-network, whether the wallets and threshold just recorded match the source Safe's current
    /// ones (the copy). `None` when this is not an add-network; `Some((None, _))` when the copy could not be read.
    async fn add_network_owner_match(
        &self,
        settings: &Settings,
        chain: &str,
        scope: Option<&crate::onboard::setup_scope::Scope>,
        signers: &[Address],
        threshold: u64,
    ) -> Option<(
        Option<bool>,
        Option<crate::onboard::copied_owners::Copied>,
        String,
    )> {
        let target = crate::kit_chain::canonicalize(chain);
        if settings.machines.values().any(|m| {
            crate::kit_chain::canonicalize(&m.chain) == target
                && crate::onboard::setup_scope::counts_as_set_up(settings, m)
        }) {
            return None;
        }
        let name = crate::onboard::add_chain_context::source_name(
            settings,
            &target,
            scope.and_then(|s| s.source_safe.as_deref()),
        )
        .ok()
        .flatten()?;
        let source = crate::onboard::add_chain_context::source(settings, &name).ok()?;
        match crate::onboard::copied_owners::read_fresh(&settings.state_dir(), &source).await {
            Ok(copied) => {
                let mut a = copied.owners.clone();
                let mut b = signers.to_vec();
                a.sort();
                b.sort();
                Some((
                    Some(a == b && copied.threshold == threshold),
                    Some(copied),
                    source.chain,
                ))
            }
            Err(_) => Some((None, None, source.chain)),
        }
    }

    #[cfg(test)]
    fn linear_facts_override() -> Option<crate::onboard::linear::LinearFacts> {
        LINEAR_FACTS_OVERRIDE.with(|o| o.borrow().clone())
    }

    async fn linear_facts(
        &self,
        settings: &Settings,
        store: &crate::onboard::quick_setup::Store,
        body: &serde_json::Value,
        surface: Option<crate::onboard::surface::Surface>,
        focus_chain: Option<&str>,
        requested_source: Option<&str>,
    ) -> Result<crate::onboard::linear::LinearFacts, McpError> {
        use crate::onboard::linear::{self, LinearFacts};
        use crate::onboard::quick_setup::QuickSetupState;

        #[cfg(test)]
        if let Some(facts) = Self::linear_facts_override() {
            return Ok(facts);
        }
        let focus_key = focus_chain
            .map(crate::kit_chain::canonicalize)
            .or_else(|| crate::onboard::surface::load_chain(&settings.state_dir()));
        let machine_chain =
            |m: &crate::settings::MachineConfig| crate::kit_chain::canonicalize(&m.chain);
        // A connected Safe that doesn't count as set up is not what the next setup step is about.
        let live = |m: &crate::settings::MachineConfig| {
            crate::onboard::setup_scope::counts_as_set_up(settings, m)
        };
        let has_focus_safe = focus_key.as_ref().is_some_and(|f| {
            settings
                .machines
                .values()
                .any(|m| live(m) && machine_chain(m) == *f)
        });
        let source_name = if let Some(focus) = focus_key.as_deref().filter(|_| !has_focus_safe) {
            // A wallet on this network that can't be used isn't one to add the network from: the
            // status is about the new wallet beside it.
            let source = requested_source.filter(|name| {
                settings
                    .machines
                    .get(*name)
                    .is_none_or(|m| m.safe.is_zero() || live(m) || machine_chain(m) != focus)
            });
            crate::onboard::add_chain_context::source_name(settings, focus, source)
                .map_err(|e| source_safe_error(settings, focus, source, &e))?
        } else {
            // This selects the status focus only; no cross-chain owner inheritance.
            requested_source
                .filter(|name| settings.machines.contains_key(*name))
                .map(str::to_string)
                .or_else(|| {
                    settings
                        .machines
                        .iter()
                        .find(|(_, m)| live(m) && m.default_context)
                        .map(|(n, _)| n.clone())
                })
                .or_else(|| {
                    settings
                        .machines
                        .iter()
                        .find(|(_, m)| live(m))
                        .map(|(n, _)| n.clone())
                })
        };
        let source_other = source_name
            .as_ref()
            .and_then(|name| settings.machines.get(name));
        let (chain, add_chain_from) =
            match (focus_key, has_focus_safe, source_other.map(machine_chain)) {
                (Some(focus), true, _) => (focus, None),
                (Some(focus), false, Some(src)) => (focus, Some(src)),
                (Some(focus), false, None) => (focus, None),
                (None, _, Some(src)) => (src, None),
                (None, _, None) => (
                    settings
                        .rpc_urls
                        .keys()
                        .next()
                        .cloned()
                        .unwrap_or_else(|| "base".into()),
                    None,
                ),
            };
        let machine = source_name
            .as_ref()
            .filter(|name| {
                settings
                    .machines
                    .get(*name)
                    .is_some_and(|m| machine_chain(m) == chain)
            })
            .cloned()
            .or_else(|| {
                settings
                    .machines
                    .iter()
                    .find(|(_, m)| machine_chain(m) == chain && live(m))
                    .map(|(name, _)| name.clone())
            })
            .or_else(|| {
                settings
                    .machines
                    .iter()
                    .find(|(_, m)| machine_chain(m) == chain && m.safe.is_zero())
                    .map(|(name, _)| name.clone())
            })
            .unwrap_or_else(|| crate::onboard::corridor::machine_name(&chain));
        let safe = settings
            .machines
            .get(&machine)
            .map(|m| m.safe)
            .filter(|s| *s != Address::ZERO)
            .or_else(|| {
                store
                    .get(&chain, QuickSetupState::SafeDeployed)
                    .ok()
                    .flatten()
                    .and_then(|r| r.actual)
            });

        let qs = body
            .get("quick_setup")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let keystore_path = settings.state_dir().join("keystore").join("operator.json");
        // First sitting: `onboarding-rpc.json` (starter `[rpc_urls]` must not skip the spoken RPC choice).
        // Add-chain: that file is the first sitting's, so ask again unless the *target* is already under `[rpc_urls]`.
        let rpc_profile = if add_chain_from.is_some() {
            settings.rpc_urls.contains_key(&chain)
                || settings
                    .rpc_urls
                    .keys()
                    .any(|k| crate::kit_chain::canonicalize(k) == chain)
        } else {
            crate::onboard::rpc_choice::load(&settings.state_dir())
                .is_some_and(|p| crate::kit_chain::canonicalize(&p.chain) == chain)
        };
        let inputs_recorded = store
            .get(&chain, QuickSetupState::CollectInputs)
            .ok()
            .flatten()
            .is_some();
        let (source_signers, source_threshold, source_owners_copied) = if add_chain_from.is_some() {
            let source = crate::onboard::add_chain_context::source(
                settings,
                source_name.as_deref().expect("resolved add-chain source"),
            )
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
            // While the owners are still to be recorded, the source Safe's CURRENT owners, read on chain; the
            // saved copy only when that read fails.
            let copied = if rpc_profile && !inputs_recorded {
                crate::onboard::copied_owners::read(&settings.state_dir(), &source)
                    .await
                    .ok()
            } else {
                None
            };
            match copied {
                Some(c) => (c.owners, c.threshold as u32, true),
                None => (
                    source
                        .owners
                        .iter()
                        .map(|a| a.parse::<Address>().expect("typed source owner"))
                        .collect(),
                    source.threshold.unwrap_or(0) as u32,
                    false,
                ),
            }
        } else {
            (Vec::new(), 0, false)
        };
        let setup_plan = crate::onboard::setup_plan::resolve(&settings.state_dir(), &chain)
            .ok()
            .flatten();
        let owner_export = setup_plan.as_ref().is_some_and(|p| {
            p.proposal_transport == crate::onboard::setup_plan::ProposalTransport::OwnerExport
        });
        let mut facts = LinearFacts {
            surface,
            operator_keystore: self.signer_operator().is_some() || keystore_path.exists(),
            rpc_profile,
            collect_inputs: inputs_recorded,
            module_deployed: linear::qs_step_done(&qs, &chain, "module_deployed")
                || store
                    .get(&chain, QuickSetupState::ModuleDeployed)
                    .ok()
                    .flatten()
                    .is_some()
                || settings
                    .machines
                    .get(&machine)
                    .is_some_and(|m| m.module != Address::ZERO),
            ownership_transferred: linear::qs_step_done(&qs, &chain, "ownership_transferred")
                || store
                    .get(&chain, QuickSetupState::OwnershipTransferred)
                    .ok()
                    .flatten()
                    .is_some(),
            proposer: linear::ProposerReadiness::Unknown(
                "Proposer readiness has not been read".into(),
            ),
            corridor_packages_installed: self
                .onboarding_package_readiness(&machine)
                .is_ok_and(|r| r.ready),
            // Composed the way batch generation counts it (the latest attempt composed a root), not any caliber file.
            corridor_composed: crate::compose::load_caliber(&settings.state_dir(), &machine)
                .is_some()
                && crate::onboard::latest_compose_attempt(&settings.state_dir(), &machine)
                    == crate::onboard::ComposeAttempt::Composed
                && crate::onboard::latest_composed_root(&settings.state_dir(), &machine)
                    .await
                    .is_some(),
            batch_proposed: linear::qs_step_done(&qs, &chain, "batch_proposed")
                || store
                    .get(&chain, QuickSetupState::BatchProposed)
                    .ok()
                    .flatten()
                    .is_some(),
            // The quick-setup picture, or this Safe's own stage list (its setup permissions are live on chain).
            // A Safe set up elsewhere, or whose receipts stop early, is still finished.
            batch_executed: linear::qs_reached_complete(&qs, &chain)
                || (body["safe"].as_str() == Some(machine.as_str())
                    && linear::stages_report_batch_executed(body)),
            aha_deposited: crate::onboard::working_kit::is_done(
                &settings.state_dir(),
                crate::onboard::working_kit::KitStep::AhaDeposit,
            ),
            safe_funded: self.snapshot_funding(&machine).0,
            first_action_tokens: self.snapshot_funding(&machine).1,
            aha_swapped: crate::onboard::working_kit::is_done(
                &settings.state_dir(),
                crate::onboard::working_kit::KitStep::AhaSwap,
            ),
            guardian_funded: false,
            watchdog_prepared: false,
            package_ids: setup_plan
                .as_ref()
                .map(|p| p.package_ids.clone())
                .unwrap_or_default(),
            chain,
            safe,
            add_chain_from,
            source_signers,
            source_threshold,
            source_owners_copied,
            batch_handed_over: false,
            owner_export,
            adopted: false,
            guardian_key_missing: false,
            limits_owed: false,
            limits_pending_signature: false,
            guardian_gas_unchecked: false,
            // The watchdog runs on unix hosts only.
            watchdog_unsupported: !cfg!(unix),
            add_chain_source_safe: None,
        };
        if facts.add_chain_from.is_some() {
            facts.add_chain_source_safe = source_name.clone();
        }
        // The operator key exists and its guardian does not.
        let guardian_ks = settings.state_dir().join("keystore").join("guardian.json");
        facts.guardian_key_missing = keystore_path.exists()
            && !guardian_ks.exists()
            && settings
                .machines
                .get(&machine)
                .is_none_or(|m| m.guardian_address.is_none());
        let machine_cfg = settings
            .machines
            .get(&machine)
            .filter(|m| m.safe != Address::ZERO && machine_chain(m) == facts.chain);
        // A Safe connected on this network that this computer's quick setup did not create.
        facts.adopted = facts.add_chain_from.is_none()
            && machine_cfg.is_some_and(|cfg| {
                match store.get(&facts.chain, QuickSetupState::SafeDeployed) {
                    Ok(Some(receipt)) => receipt.actual.is_some_and(|a| a != cfg.safe),
                    Ok(None) => !facts.collect_inputs,
                    // An unreadable receipt is not proof either way.
                    Err(_) => false,
                }
            });
        #[cfg(feature = "write")]
        if !facts.batch_executed
            && let Some(cfg) = machine_cfg
        {
            // The owner's limits, owed before the batch.
            let route = self.setup_mandate_route(&machine, cfg);
            let active = crate::governance::mandate_active(&self.pipeline(), &machine).is_true();
            facts.limits_owed = route["required"] == true && !active;
            facts.limits_pending_signature = route["pending_proposal"] == true;
            // The setup batch is with the owner once it was queued in their Safe app or its file was downloaded.
            if let (Ok(Some(digest)), Some(chain_id)) = (
                super::finalize_setup::initial_artifact_digest(
                    &settings.state_dir(),
                    &machine,
                    cfg,
                ),
                crate::chain::chain_id_for(&cfg.chain),
            ) {
                let state = settings.state_dir();
                facts.batch_handed_over = batch_handed_over(&state, chain_id, cfg.safe, digest);
                // Downloaded and never queued: the file is the route, whatever the plan said.
                facts.owner_export |= facts.batch_handed_over
                    && !queued_for_the_owner(&state, chain_id, cfg.safe, digest);
            }
        }
        if facts.batch_executed
            && let Some(cfg) = settings.machines.get(&machine)
        {
            let health =
                crate::read_timing::timed("linear_gas_health", self.gas_health(&machine, None))
                    .await;
            facts.guardian_funded = health["guardian"]["sufficient"] == true;
            // Unread is "couldn't check", not "needs funding".
            facts.guardian_gas_unchecked = health["guardian"]["sufficient"].is_null();
            if let Some(guardian) =
                crate::settings::guardian_address_for(cfg, &settings.state_dir())
                && let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain)
            {
                let scope = crate::watchdog_runtime::Scope {
                    chain_id,
                    safe: cfg.safe,
                    module: cfg.module,
                    guardian: guardian.address,
                };
                facts.watchdog_prepared = crate::watchdog_runtime::load(&settings.state_dir())
                    .is_some_and(|c| c.matches(&scope, chrono::Utc::now().timestamp()));
            }
        }
        facts.proposer = if owner_export {
            linear::ProposerReadiness::OwnerExport
        } else {
            crate::read_timing::timed("proposer", self.live_proposer_readiness(&facts)).await
        };
        Ok(facts)
    }

    /// Whether the latest balance snapshot holds anything, and the registered token symbols (USDC first,
    /// no native unit) for the funding ask. Read from the stored snapshot; no chain call.
    fn snapshot_funding(&self, machine: &str) -> (bool, Vec<String>) {
        let Ok(Some(row)) = self.inner.indexer.lock().unwrap().latest_snapshot(machine) else {
            return (false, Vec::new());
        };
        let balances: Vec<crate::portfolio::StoredBalance> =
            serde_json::from_str(&row.balances_json).unwrap_or_default();
        let native = self
            .settings()
            .machines
            .get(machine)
            .and_then(|c| crate::kit_chain::network_by_key(&c.chain))
            .map(|n| n.native_symbol.to_string())
            .unwrap_or_default();
        let funded = balances.iter().any(|b| {
            b.raw
                .parse::<alloy::primitives::U256>()
                .is_ok_and(|v| !v.is_zero())
        });
        let mut symbols: Vec<String> = balances
            .iter()
            .filter_map(|b| b.symbol.clone())
            .filter(|s| !s.is_empty() && !s.starts_with("0x") && *s != native)
            .collect();
        symbols.dedup();
        if let Some(i) = symbols.iter().position(|s| s == "USDC") {
            let usdc = symbols.remove(i);
            symbols.insert(0, usdc);
        }
        (funded, symbols)
    }

    async fn completion_summary(&self, machine: &str) -> Result<serde_json::Value, McpError> {
        let settings = self.settings();
        let cfg = self.machine_cfg(machine)?;
        let setup = self
            .verify_setup(Parameters(super::VerifySetupArgs {
                machine: Some(machine.into()),
            }))
            .await?;
        let setup: serde_json::Value = setup
            .content
            .iter()
            .find_map(|c| c.as_text().and_then(|t| serde_json::from_str(&t.text).ok()))
            .ok_or_else(|| McpError::internal_error("Readiness returned no evidence", None))?;
        if setup["ready"] != true {
            return Ok(
                serde_json::json!({"ready":false,"reason":"Orbit's full check of your Safe isn't finished yet.","setup":setup}),
            );
        }
        let portfolio = self.portfolio_for(machine, true).await?;
        // A configuration-only Safe has no root by design (every installed package declares no positions
        // here), so "module enabled, operator authorised, no root owed" is complete; there is no library to match.
        let configuration_only = self.configuration_only_setup(machine, &cfg)
            && portfolio.guardrails.root == format!("{:?}", alloy::primitives::B256::ZERO);
        if !portfolio.warnings.is_empty()
            || portfolio.data_age_seconds > 10
            || (!configuration_only && !portfolio.guardrails.root_matches_local_rootfile.is_true())
            || portfolio.guardrails.paused
            || portfolio.guardrails.suspended
        {
            return Ok(
                serde_json::json!({"ready":false,"reason":"Orbit can't see your Safe's current balances yet.","warnings":portfolio.warnings}),
            );
        }
        let libraries = self.libraries();
        let root = if configuration_only {
            None
        } else {
            let lib = libraries
                .get(machine)
                .filter(|l| {
                    !l.is_placeholder() && format!("{:?}", l.root()) == portfolio.guardrails.root
                })
                .ok_or_else(|| {
                    McpError::invalid_params(
                        "Active instruction root does not match the loaded library",
                        None,
                    )
                })?;
            Some(lib.root())
        };
        let gas = self
            .gas_health(machine, root.map(|r| format!("{r:?}")).as_deref())
            .await;
        let guardian = crate::settings::guardian_address_for(&cfg, &settings.state_dir())
            .ok_or_else(|| McpError::invalid_params("Guardian identity unavailable", None))?;
        let scope = crate::watchdog_runtime::Scope {
            chain_id: crate::chain::chain_id_for(&cfg.chain).unwrap_or_default(),
            safe: cfg.safe,
            module: cfg.module,
            guardian: guardian.address,
        };
        let healthy = crate::watchdog_runtime::load(&settings.state_dir())
            .is_some_and(|c| c.matches(&scope, chrono::Utc::now().timestamp()));
        if gas["guardian"]["sufficient"] != true || !healthy {
            return Ok(
                serde_json::json!({"ready":false,"reason":"Your guardian's gas or protection isn't confirmed yet.","next":"fund_guardian then prepare_watchdog"}),
            );
        }
        let row = self
            .inner
            .indexer
            .lock()
            .unwrap()
            .latest_snapshot(machine)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?
            .ok_or_else(|| McpError::internal_error("No current balance snapshot", None))?;
        let balances: Vec<crate::portfolio::StoredBalance> =
            serde_json::from_str(&row.balances_json)
                .map_err(|_| McpError::internal_error("Balance snapshot unreadable", None))?;
        // The funding ask, then the next moves ("Build your portfolio" first and recommended). One pass over
        // the snapshot gives the funding state, the funded rows and `next`.
        let network = crate::kit_chain::display_name(&cfg.chain);
        let native = crate::kit_chain::network_by_key(&cfg.chain)
            .map(|n| n.native_symbol.to_string())
            .unwrap_or_default();
        let suggested = crate::onboard::linear::first_action_tokens(&portfolio, &native);
        let address = cfg.safe.to_checksum(None);
        let (funding, funded, next) = crate::onboard::linear::completion_from_snapshot(
            balances, &network, &address, &suggested,
        );
        let erc20: Vec<_> = gas["active_erc20_transfer_permissions"]["permissions"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| {
                funded.iter().any(|b| {
                    b.address
                        .eq_ignore_ascii_case(p["token_address"].as_str().unwrap_or(""))
                })
            })
            .collect();
        let native: Vec<_> = gas["refill_affordability"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| {
                p["sufficient_wrapped_balance"] == true && gas["operator"]["sufficient"] == true
            })
            .collect();
        let mut prompts = vec![format!(
            "Show the balances and active permissions of my {} Safe.",
            cfg.chain
        )];
        if let Some(p) = erc20.first() {
            prompts.push(format!(
                "Simulate a transfer of token {} to my allowed recipient {}.",
                p["token_address"].as_str().unwrap_or(""),
                p["recipient"].as_str().unwrap_or("")
            ));
        }
        if !native.is_empty() {
            prompts.push("Check which approved native gas top-ups are needed.".into());
        }
        let packages =
            self.inner.packages.list(machine).map_err(|e| {
                McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
            })?;
        let is_funded = funding == crate::onboard::linear::SafeFunding::Funded;
        // The backup is asked here, once setup is done, never before it: an unsaved backup (postponed or
        // never asked) is said once, as something still open and not as another next move.
        #[cfg(feature = "write")]
        let next =
            completion_next_with_backup(&crate::recovery::status(&settings.state_dir()), next);
        if is_funded
            && !crate::onboard::working_kit::is_done(
                &settings.state_dir(),
                crate::onboard::working_kit::KitStep::AhaDeposit,
            )
        {
            let _ = crate::onboard::working_kit::record(
                &settings.state_dir(),
                crate::onboard::working_kit::KitStep::AhaDeposit,
            );
        }
        Ok(
            serde_json::json!({"ready":true,"safe":machine,"safe_address":cfg.safe,"chain":cfg.chain,"root":root,"configuration_only":configuration_only,
            "watchdog":"verified healthy cycle","funded_assets":funded,"installed_packages":packages.iter().map(|p|p.package_id.as_str()).collect::<Vec<_>>(),
            "funded_active_erc20_permissions":erc20,"affordable_native_permissions":native,
            // A Gas Top Up the Safe cannot pay for yet, said plainly.
            "gas_top_up_note":gas["refill_affordability"].as_array().and_then(|a| a.iter().find_map(|p| p["source_note"].as_str())),
            // The agent's own steps for that note (tool names stay out of it).
            "gas_top_up_agent_next":gas["refill_affordability"].as_array().and_then(|a| a.iter().find_map(|p| p["agent_next"].as_str())),
            "safe_funding":{"address":address,"network":network,"suggested":suggested,"funded":is_funded},
            "prompts":prompts,"next":next}),
        )
    }

    async fn live_proposer_readiness(
        &self,
        facts: &crate::onboard::linear::LinearFacts,
    ) -> crate::onboard::linear::ProposerReadiness {
        use crate::onboard::{linear::ProposerReadiness, proposer::DelegatePresence};
        let Some(safe) = facts.safe else {
            return ProposerReadiness::Unknown("Safe address is unavailable".into());
        };
        let Some(operator) = self.signer_operator() else {
            return ProposerReadiness::Unknown("Operator address is unavailable".into());
        };
        let Some(chain_id) = crate::chain::chain_id_for(&facts.chain) else {
            return ProposerReadiness::Unknown("Chain identity is unavailable".into());
        };
        let providers = self.providers();
        let provider = match providers.get(&facts.chain) {
            Ok(provider) => provider,
            Err(error) => {
                return ProposerReadiness::Unknown(format!("RPC is unavailable: {error}"));
            }
        };
        let http = crate::onboard::service_reads::Client::for_state(&self.settings().state_dir());
        let delegate = crate::onboard::proposer_key::delegate_for(
            &self.settings().state_dir(),
            chain_id,
            safe,
            operator,
        );
        match crate::onboard::proposer::delegate_is_registered_by_current_owner(
            provider, &http, chain_id, safe, delegate,
        )
        .await
        .presence
        {
            DelegatePresence::Registered => ProposerReadiness::Registered,
            DelegatePresence::Absent => ProposerReadiness::Absent,
            DelegatePresence::Unasked(reason) => ProposerReadiness::Unknown(reason),
        }
    }

    /// The onboarding status for one safe, from the shared facts.
    pub(crate) async fn onboarding_status_for(
        &self,
        machine: &str,
    ) -> crate::onboarding::OnboardingStatus {
        self.onboarding_status_with(machine, true).await
    }

    /// A gate on an earlier stage (compose_root, get_checkout_draft) passes `read_funding: false`, so it
    /// never waits on a live balance read it does not use.
    pub(crate) async fn onboarding_status_with(
        &self,
        machine: &str,
        read_funding: bool,
    ) -> crate::onboarding::OnboardingStatus {
        // Boxed: the stage facts' joined reads make a large future, and this runs inside every ordering gate.
        let (mut facts, extras) =
            Box::pin(self.onboarding_facts_and_extras(machine, read_funding)).await;
        // `setup_ready` is verify_setup's own verdict, carried or absent. It cannot be recomputed here
        // (verify_setup is ~170-210 chain reads and this runs on `compose_root`'s ordering gate), so it is
        // carried when real and `unknown` when not; see `setup::Verdict`. Read once, from this process or the
        // shared record, so readiness and the blockers come from the same verdict.
        let verdict = self.setup_verdict(machine);
        facts.setup_ready =
            crate::setup::carried_verdict(verdict.as_ref(), chrono::Utc::now().timestamp());
        // Who is blocking, carried from the same verdict and never recomputed: this surface has no
        // `SetupReport` to form a second opinion from.
        facts.third_party_blockers = verdict.map(|v| v.third_party).unwrap_or_default();
        crate::onboarding::status_with(machine, &facts, &extras)
    }

    /// What `verify_setup` last actually said about this machine, or `unknown`. Separated from
    /// [`Self::onboarding_status_for`] so the wiring is assertable on its own.
    #[cfg(test)]
    pub(crate) fn carried_setup_verdict(&self, machine: &str) -> crate::setup::CarriedReadiness {
        crate::setup::carried_verdict(
            self.setup_verdict(machine).as_ref(),
            chrono::Utc::now().timestamp(),
        )
    }

    /// The last `verify_setup` verdict for this Safe from ANY Orbit process on this machine: the freshest
    /// of this process's own and the shared record in the state dir. The shared record counts only when
    /// it covers the chain, Safe, module and root configured here now. The caller applies the age limit
    /// (`carried_verdict`).
    pub(crate) fn setup_verdict(&self, machine: &str) -> Option<crate::setup::Verdict> {
        let own = self
            .inner
            .setup_verdicts
            .lock()
            .expect("verdict mutex")
            .get(machine)
            .cloned();
        let scope = self.setup_verdict_scope(machine);
        let stored = scope
            .as_ref()
            .and_then(|_| crate::setup::verdict_store::read(&self.state_dir(), machine));
        crate::setup::verdict_store::freshest(
            own.as_ref(),
            stored,
            scope.as_ref(),
            chrono::Utc::now().timestamp(),
        )
    }

    /// What a verdict must cover to speak for this Safe here, now: the same fields `verify_setup`
    /// records, read from this process's config and loaded instruction library. `None` when no library is loaded.
    fn setup_verdict_scope(&self, machine: &str) -> Option<crate::setup::verdict_store::Scope> {
        let settings = self.settings();
        let cfg = settings.machines.get(machine)?;
        let libraries = self.libraries();
        let lib = libraries.get(machine)?;
        Some(crate::setup::verdict_store::Scope {
            machine: machine.to_string(),
            chain: cfg.chain.clone(),
            safe: cfg.safe,
            module: cfg.module,
            root: lib.root(),
        })
    }

    #[tool(
        description = "LOCAL FILES. Set aside an unfinished add-a-network setup so the owner page stops resuming it: pass source_safe (the source Safe's configured name) and chain (the network being added). Only the resume suggestion changes; the saved progress and receipts stay, and running setup on that network again resumes it. Refused for another Safe's setup. Nothing is signed or sent."
    )]
    pub(crate) async fn set_aside_add_chain(
        &self,
        Parameters(a): Parameters<SetAsideAddChainArgs>,
    ) -> Result<CallToolResult, McpError> {
        let settings = self.settings();
        crate::onboard::setup_scope::set_aside(&settings, &a.safe, &a.chain).map_err(|e| {
            McpError::invalid_params(
                crate::redact::scrub(&e),
                Some(serde_json::json!({"code":"set_aside_refused"})),
            )
        })?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({"safe": a.safe, "chain": a.chain, "set_aside": true, "signed": false, "sent": false,
                "next": "Choose the network to add. The set-aside setup resumes if its network is chosen again."}),
        ))]))
    }

    #[tool(
        description = "READ local state. Shared add-chain context for Manage and onboarding, bound to explicit source Safe/chain identity and optional destination identity. Returns saved owner provenance, destination inputs/plan/receipts, capability and RPC metadata, return context and revision. Never writes, copies permissions, verifies live readiness or guarantees the same Safe address. Saved owner wallets are provenance only: the new Safe takes the wallets and threshold that control the source Safe now, read on chain (get_onboarding_status add_chain, owners_copied), and the owner reviews the saved ones only when that read fails; unavailable is not an empty confirmed owner set. Pass source_safe (the Safe the network is added from) and chain (the network being added), and name the destination with safe once it exists; expected_source_safe, expected_source_chain_id, expected_safe and expected_chain_id are optional checks, and return_to is optional (manage_networks by default). Keep the returned revision as context_revision for the add-network calls."
    )]
    pub(crate) async fn get_add_chain_context(
        &self,
        Parameters(args): Parameters<crate::onboard::add_chain_context::Args>,
    ) -> Result<CallToolResult, McpError> {
        let settings = self.settings();
        let mut context = crate::onboard::add_chain_context::read(&settings, &args)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        copy_source_owners(&settings, &args.source_safe, &mut context).await;
        // The source Safe's installed packages, so the page can record the same selection for the new network.
        if let Ok(packages) = self.inner.packages.list(&args.source_safe) {
            context["copied_packages"] = serde_json::json!(
                packages
                    .iter()
                    .map(|p| p.package_id.as_str())
                    .collect::<Vec<_>>()
            );
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &context,
        ))]))
    }

    #[tool(
        description = "READ. The onboarding state machine for a safe: every stage with its state (blocked | pending | active | done | unknown), who must act, the next action, and a contact path when the actor is a third party. This is the object that answers \"what remains and who must act\" — ask it instead of reconstructing progress from other tools. ASK UI vs CHAT FIRST: until `record_onboarding_surface` is recorded, the response carries `ask_first` and a blank slate's `next` is that question — do not ask for a Safe address yet. Ordering is ENFORCED, not advised: tools whose prerequisite stage is unsatisfied refuse and name the missing stage. Also carries `quick_setup` — Option 1 Quick Setup's per-CHAIN picture (stage states, receipts, verdicts, how far the run reached and why it stopped): pass `chain` for one chain (Orbit-supported even before `[rpc_urls]` — that is add-a-chain: confirm signers, already_held skips the mint); with no `safe` and no default context it answers every configured chain instead of refusing (`safe: null`, `safe_note` says why). Also carries `paid_plan` — a SEPARATE resumable Basic/Pro upgrade rail, not first sitting. Follow `paid_plan.next` only when the human asks to upgrade; they may stay on the free working kit. Once setup is complete and verified the finished setup steps (stages, quick_setup receipts) are left out (`onboarding_complete: true`); everything that can still change stays. Pass detail=true for the full picture. `current_stage_id` is the same id as `current` until the owner's setup batch has executed; from then on it is the row in `stages` the Safe is at (or `done`). With `chain` for a network being added and more than one Safe that could be its source, pass `safe` as the Safe to copy from."
    )]
    pub(crate) async fn get_onboarding_status(
        &self,
        Parameters(args): Parameters<OnboardingStatusArgs>,
    ) -> Result<CallToolResult, McpError> {
        // Boxed: the reads this status runs at once make one large future, and every caller that awaits
        // this tool would otherwise carry it on its own stack.
        Box::pin(async move {
        let settings = self.settings();
        // The quick-setup receipt store lives under THIS Orbit's state dir (`Settings::state_dir`), not the
        // process-global free function.
        let store =
            crate::onboard::quick_setup::Store::new(settings.state_dir().join("quick-setup"));
        let mut chains: Vec<String> = settings.rpc_urls.keys().cloned().collect();
        chains.sort();

        // Which chains to picture: an explicit `chain` (Orbit-supported even
        // before it is under `[rpc_urls]`, so add-a-chain can ask for RPC),
        // a configured `[rpc_urls]` key, else the safe's own chain, else all.
        let selected: Vec<String> = match &args.chain {
            Some(c) => {
                if let Some(row) = crate::kit_chain::network_by_key(c) {
                    vec![row.key.to_string()]
                } else if chains.iter().any(|k| k == c) {
                    vec![c.clone()]
                } else {
                    return Err(McpError::invalid_params(
                        format!(
                            "unknown chain `{c}`; configured under [rpc_urls]: {}",
                            if chains.is_empty() {
                                "(none)".to_string()
                            } else {
                                chains.join(", ")
                            }
                        ),
                        None,
                    ));
                }
            }
            None => Vec::new(), // decided below, once the safe is known
        };
        // A blank slate (no `safe`, no default context) is the quick-setup situation, so it is answered rather
        // than refused; the refusal travels verbatim as `safe_note` so the agent learns how to name a safe.
        let requested_source = args.machine.clone();
        // resolve_machine selects a name; it does not validate explicit names.
        // Missing selection is an error, while a configured zero-address
        // placeholder remains valid for setup and must keep its own scope.
        if let Some(name) = &requested_source
            && !settings.machines.contains_key(name)
        {
            return Err(McpError::invalid_params(
                unknown_safe_message(name, &settings),
                Some(serde_json::json!({"code": "unknown_safe", "argument": "safe"})),
            ));
        }
        let resolved = self.resolve_machine(args.machine);
        let names: Vec<String> = if !selected.is_empty() {
            selected
        } else {
            // EVERY configured target's chain, not the default context's one, so a chain being added appears in
            // the per-chain picture. A blank slate has no machines, so it falls through to the configured RPC
            // chains, which is quick setup's own case.
            {
                let mut from_targets: Vec<String> = settings
                    .machines
                    .values()
                    .map(|m| m.chain.clone())
                    .filter(|c| chains.contains(c))
                    .collect();
                from_targets.sort();
                from_targets.dedup();
                if from_targets.is_empty() {
                    chains.clone()
                } else {
                    from_targets
                }
            }
        };
        // Verdicts per chain from the machine's ONE gatherer (`onboard::evidence::gather`) and "what next"
        // from its ONE driver (`onboard::driver::next_action`), when there is an operator to ask about and a
        // provider to ask; otherwise the reason, per state, named, never `Absent` by default. This surface
        // gathers nothing and decides nothing.
        // `orbit-mcp init`'s starter is not a Safe. Keep `safe: null`; still attach the stage body so
        // packages and a mandate stay visible.
        let placeholder = match &resolved {
            Ok((machine, _)) => settings
                .machines
                .get(machine)
                .filter(|m| m.safe == alloy::primitives::Address::ZERO)
                .map(|_| machine.clone()),
            Err(_) => None,
        };
        // The reads below that do not depend on one another run at once: the per-chain verdicts, the Safe's
        // own stage facts, its fallback-handler health, the endpoint reachability check and a first-swap
        // quote for a module that was already recorded.
        // The stage facts are for the placeholder or the resolved Safe, as the body below is built; the
        // health and reachability reads are for the Safe the body names (`body["safe"]`).
        let status_target: Option<String> = match (&resolved, &placeholder) {
            (Ok(_), Some(name)) => Some(name.clone()),
            (Ok((machine, _)), None) => Some(machine.clone()),
            (Err(_), _) => None,
        };
        let named_safe: Option<String> = match (&resolved, &placeholder) {
            (Ok((machine, _)), None) => Some(machine.clone()),
            _ => None,
        };
        let early_reach_chain = args
            .chain
            .as_deref()
            .map(crate::kit_chain::canonicalize)
            .or_else(|| {
                named_safe
                    .as_deref()
                    .and_then(|name| settings.machines.get(name))
                    .map(|cfg| crate::kit_chain::canonicalize(&cfg.chain))
            });
        // A first-swap quote only for a module whose receipt is already
        // recorded; one the verdicts adopt in this call is asked after them.
        #[cfg(feature = "write")]
        let early_swap_chains: Vec<String> = names
            .iter()
            .filter(|chain| module_landed(&store, chain))
            .cloned()
            .collect();
        let status_read = Box::pin(async {
            match &status_target {
                Some(name) => Some(
                    crate::read_timing::timed("stage_facts", self.onboarding_status_for(name))
                        .await,
                ),
                None => None,
            }
        });
        let health_read = Box::pin(async {
            let machine = named_safe.as_deref()?;
            let cfg = self.machine_cfg(machine).ok()?;
            let provider = self.providers().get(&cfg.chain).ok()?.clone();
            crate::read_timing::timed(
                "safe_health",
                crate::safe_fallback::status_health(&provider, cfg.safe),
            )
            .await
        });
        let reach_read = Box::pin(async {
            match &early_reach_chain {
                Some(chain) => {
                    crate::read_timing::timed(
                        "rpc_reachable",
                        run_endpoint_reachable(&settings, chain),
                    )
                    .await
                }
                None => None,
            }
        });
        #[cfg(feature = "write")]
        let swaps_read = Box::pin(async {
            let mut early = std::collections::BTreeMap::new();
            for chain in &early_swap_chains {
                let v =
                    crate::read_timing::timed("first_swap", self.first_swap_status(chain)).await;
                early.insert(chain.clone(), v);
            }
            early
        });
        #[cfg(not(feature = "write"))]
        let swaps_read = Box::pin(async {});
        let operator = self.signer_operator();
        let providers = self.providers();
        let http = crate::feed::curator_http_client();
        let quick_setup_read = Box::pin(async {
            let mut quick_setup = serde_json::Map::new();
            // The skip list is computed so a covered mandate is known to be covered; otherwise the row, `reached`,
            // `stopped_because` and `next` would disagree with the runner.

            for chain in &names {
                // Computed with the SAME argument the runner passes (`req.chain_name`), so the two surfaces cannot
                // answer differently.
                #[cfg(feature = "write")]
                let skip = self.setup_skip_decision(chain);
                #[cfg(not(feature = "write"))]
                let skip = crate::onboard::quick_setup::SkipDecision::undecidable_without_policy();

                // The ONE gatherer, shared with the wizard's rail endpoint, so the two surfaces cannot drift.
                #[allow(unused_mut)]
                let (_safe, mut verdicts) = crate::read_timing::timed(
                    "quick_setup_verdicts",
                    crate::onboarding_quick_setup::verdicts_for_chain(
                        &store,
                        &http,
                        chain,
                        operator,
                        providers.get(chain).map_err(Into::into),
                        &skip,
                    ),
                )
                .await;
                // The same reading the wizard's rail gets.
                #[cfg(feature = "write")]
                self.mandate_wait_needs_a_proposal(chain, &mut verdicts);
                let next = crate::onboard::driver::next_action(&verdicts);
                let picture = crate::onboarding_quick_setup::quick_setup_status(
                    &store, chain, operator, &verdicts, &next,
                );
                let mut value = serde_json::to_value(picture)
                    .unwrap_or_else(|e| serde_json::json!({ "error": e.to_string() }));
                // A chain that already has a Safe AND a module does not need quick setup (it would deploy a NEW
                // Safe and refuse on this chain). The addition is ADDITIVE: the picture keeps the user's own
                // quick-setup receipts, and the suggestion is skipped by `cli.rs::print_quick_setup` for a chain
                // carrying this field. The decision is here because this is where the machine config is in scope.
                // `configured_on_chain` decides what counts as a real Safe on a chain (placeholders excluded).
                let complete: Vec<String> =
                    crate::onboard::context::configured_on_chain(&settings.machines, chain)
                        .into_iter()
                        .filter(|(name, _)| {
                            settings.machines.get(name).is_some_and(|cfg| {
                                cfg.module != alloy::primitives::Address::ZERO
                                    // For a wallet Orbit can't confirm as the user's, a new one is what it offers.
                                    && !crate::onboard::connected_safe::mark_stands(&settings, cfg)
                                    // Not the Safe this chain's own quick setup created while that setup is still running.
                                    && !(store
                                        .get(
                                            chain,
                                            crate::onboard::quick_setup::QuickSetupState::SafeDeployed,
                                        )
                                        .ok()
                                        .flatten()
                                        .and_then(|r| r.actual)
                                        == Some(cfg.safe)
                                        && !self.first_setup_complete(name, cfg))
                            })
                        })
                        .map(|(name, safe)| format!("[safes.{name}] = {safe}"))
                        .collect();
                if !complete.is_empty()
                    && let Some(obj) = value.as_object_mut()
                {
                    // Facts, not a warning: a second Safe on one chain is an intended use, so this states what exists
                    // and what quick setup does, and stops.
                    obj.insert(
                        "not_needed".to_string(),
                        serde_json::json!(format!(
                            "`{chain}` already has a Safe and module configured: {}. Quick setup \
                         deploys a NEW Safe, so it is not a step on this chain.",
                            complete.join(", ")
                        )),
                    );
                }
                quick_setup.insert(chain.clone(), value);
            }
            serde_json::Value::Object(quick_setup)
        });
        // The chain reads go one at a time on the chain's endpoint, so a page load never crowds the
        // watchdog's own polls; nothing in Orbit paces direct reads, so this is the bound. Only the
        // first-swap quote, a quote service and not the chain, runs beside them.
        let chain_reads = Box::pin(async {
            let quick_setup = quick_setup_read.await;
            let status = status_read.await;
            let health = health_read.await;
            let reach = reach_read.await;
            (quick_setup, status, health, reach)
        });
        #[allow(clippy::let_unit_value, unused_variables)]
        let ((quick_setup, mut prefetched_status, early_health, early_reach), early_swaps) =
            tokio::join!(chain_reads, swaps_read);
        // The network the setup's own (still undeployed) Safe is on.
        let placeholder_chain = placeholder
            .as_deref()
            .and_then(|name| settings.machines.get(name))
            .map(|cfg| crate::kit_chain::canonicalize(&cfg.chain));
        // The stage the Safe's own stage states put first.
        let mut stage_cursor: Option<&'static str> = None;
        // The one network whose quick-setup entry may move `current`: the asked network, else the named
        // Safe's own; and whether that is the Safe's own network.
        let cursor_scope = |name: &str| -> Option<(String, bool)> {
            let own = settings.machines.get(name).map(|cfg| cfg.chain.clone())?;
            Some(match args.chain.as_deref() {
                Some(asked) => {
                    let same = crate::kit_chain::canonicalize(asked)
                        == crate::kit_chain::canonicalize(&own);
                    (asked.to_string(), same)
                }
                None => (own, true),
            })
        };
        // Its own state machine, off this status's poll frame (stack size).
        let mut body = Box::pin(async {
            Ok::<serde_json::Value, McpError>(match (resolved, placeholder) {
            (Ok(_), Some(name)) => {
                // 0x0 is not a Safe (keep `safe: null`), but work already done on that block (packages, mandate) must still be visible.
                let status = match prefetched_status.take() {
                    Some(status) => status,
                    None => self.onboarding_status_for(&name).await,
                };
                stage_cursor = status.current.map(|s| s.label());
                let mut v = serde_json::to_value(&status).map_err(|e| {
                    McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                })?;
                v["safe"] = serde_json::Value::Null;
                v["safe_note"] = serde_json::json!(format!(
                    "no safe is configured yet: `[safes.{name}]` still carries the starter's zero-address placeholder — setup creates one, with a working owner page"
                ));
                // `summary` is `next: identity_ok`, which does not apply to 0x0.
                v["quick_setup"] = quick_setup;
                // The 0x0 block is not a Safe, unless the 9-step rail already deployed one; then `current` follows
                // that rail, not identity_ok.
                let moved = cursor_scope(&name).is_some_and(|(chain, own)| {
                    crate::onboard::corridor::apply_cursor_to_status(&mut v, &chain, own)
                });
                if !moved {
                    let placeholder_next = "Setup creates the Safe: follow this status's next.";
                    // Summary in owner words; next carries the tools.
                    v["summary"] = serde_json::json!(
                        "No Safe is set up yet: setup creates one for you."
                    );
                    if let Some(stages) = v["stages"].as_array_mut() {
                        for s in stages {
                            if s["stage"] == "identity_ok" {
                                s["next_action"] = serde_json::json!(placeholder_next);
                            }
                        }
                    }
                }
                v
            }
            (Ok((machine, _source)), None) => {
                let status = match prefetched_status.take() {
                    Some(status) => status,
                    None => self.onboarding_status_for(&machine).await,
                };
                stage_cursor = status.current.map(|s| s.label());
                let mut v = serde_json::to_value(&status).map_err(|e| {
                    McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                })?;
                v["quick_setup"] = quick_setup;
                if let Some((chain, own)) = cursor_scope(&machine) {
                    crate::onboard::corridor::apply_cursor_to_status(&mut v, &chain, own);
                }
                // Where each package step stands.
                let steps = self.activation_status(&machine);
                // A change Orbit finished by itself owes its packages' steps; the agent's finalize_checkout starts
                // them. Nothing is shown to the owner for it.
                #[cfg(feature = "write")]
                if let Some(scope) =
                    crate::owner::pending_changes::scope_of(&self.pipeline(), &machine)
                    && let Some(next) = crate::owner::pending_changes::activation_owed_ids(
                        &self.settings().state_dir(),
                        &scope,
                    )
                    .into_iter()
                    .find_map(|id| super::checkout_tools::activation_owed_next(&machine, id, &steps))
                {
                    v["next"] = serde_json::json!(format!(
                        "{} Call finalize_checkout with safe {} and id {}.",
                        next["why"].as_str().unwrap_or_default(),
                        machine,
                        next["args"]["id"].as_str().unwrap_or_default()
                    ));
                    v["next_action"] = next;
                }
                if steps.as_array().is_some_and(|a| !a.is_empty()) {
                    v["activation_steps"] = steps;
                }
                v
            }
            (Err(refusal), _) => serde_json::json!({
                "safe": serde_json::Value::Null,
                "safe_note": refusal.message,
                "quick_setup": quick_setup,
            }),
            })
        })
        .await?;
        // Its own state machine, off this status's poll frame (stack size).
        Box::pin(async {
        // Add-a-network setups still in progress from the requested Safe, so the page resumes one instead
        // of asking for the network.
        if let Some(source) = requested_source.as_deref() {
            body["add_chain_in_progress"] = serde_json::json!(
                self.add_chain_in_progress(source)
                    .iter()
                    .map(|id| serde_json::json!({"chain": id.chain, "chain_id": id.chain_id}))
                    .collect::<Vec<_>>()
            );
        }
        if let Some(name) = body["safe"].as_str().filter(|_| requested_source.is_some()) {
            match crate::onboard::setup_scope::resume_for_configured(&settings, name) {
                Ok(Some(identity)) => body["setup_resume"] = serde_json::json!(identity),
                Ok(None) => {}
                Err(reason) => body["setup_resume_error"] = serde_json::json!(reason),
            }
        }
        // Every configured target, ALWAYS, not just the default context's one chain. This is context, not a
        // decision: what exists, what the user declared, and where those two disagree. Nothing here refuses
        // and nothing here picks a winner.
        let routes =
            crate::onboard::route::Store::new(settings.state_dir().join("onboarding-route"));
        body["targets"] = serde_json::json!(crate::onboard::context::targets(
            &settings.machines,
            &routes
        ));
        if chains.is_empty() {
            body["quick_setup_note"] = serde_json::json!(
                "no chains are configured under [rpc_urls], so there is no chain to quick-set-up on"
            );
        }
        // Who pays, on the surface an agent reads. `payment_modes` is the machine's own token, for an agent
        // that wants to branch on it; `who_pays` is the sentence, from `rail::payment_line_for`, so there is
        // one wording. Not per chain: who pays is a property of this build, and `curator_x402::payment_modes()`
        // is asked, never asserted.
        let payment_modes = crate::curator_mint::payment_modes();
        body["networks"] = serde_json::json!(crate::kit_chain::network_capabilities());
        body["payment"] = serde_json::json!({
            "payment_modes": payment_modes,
            "who_pays": crate::onboard::rail::payment_line_for(payment_modes)
                .map(|line| line.trim_end().to_string()),
        });
        // Free Working Kit: a first-swap quote once the module exists. Agents read this surface, and a
        // fork or tx-service wait never reaches Complete.
        #[cfg(feature = "write")]
        {
            let mut swaps = serde_json::Map::new();
            for chain in &names {
                let module_live = module_landed(&store, chain);
                if !module_live {
                    continue;
                }
                let v = match early_swaps.get(chain) {
                    Some(v) => v.clone(),
                    None => {
                        crate::read_timing::timed("first_swap", self.first_swap_status(chain)).await
                    }
                };
                if let Some(v) = v {
                    swaps.insert(chain.clone(), v.for_status());
                }
            }
            if !swaps.is_empty() {
                body["first_swap"] = serde_json::Value::Object(swaps);
            }
        }
        // Request-then-collect exits a package declares (`async_actions`): one row per position whose
        // withdrawal is pending, ready or could not be checked. Read only when an installed package declares
        // such exits, so every other Safe makes no extra read.
        #[cfg(feature = "write")]
        if let Some(machine) = body["safe"].as_str().map(str::to_string)
            && self
                .inner
                .packages
                .list(&machine)
                .is_ok_and(|ps| ps.iter().any(|p| !p.manifest.async_actions.is_empty()))
            // A status read only needs the saved reading.
            && let Ok(doc) = crate::read_timing::timed(
                "async_actions",
                self.portfolio_read(&machine, crate::portfolio::Freshness::Cached, &[]),
            )
            .await
            && let Some(rows) = crate::pending_collect::rows_for_status(&doc)
        {
            body["async_actions"] = rows;
        }
        // Safe health: a fallback handler that can receive receipts. ADVISORY: never moves readiness or
        // completion. Only for a configured Safe; silent when set or unreadable (verify_setup's
        // `safe_fallback_handler` line carries the details).
        if let Some(machine) = body["safe"].as_str().map(str::to_string) {
            let health = if named_safe.as_deref() == Some(machine.as_str()) {
                early_health
            } else {
                match self.machine_cfg(&machine) {
                    Ok(cfg) => match self.providers().get(&cfg.chain) {
                        Ok(provider) => {
                            crate::safe_fallback::status_health(provider, cfg.safe).await
                        }
                        Err(_) => None,
                    },
                    Err(_) => None,
                }
            };
            if let Some(health) = health {
                body["safe_health"] = health;
            }
        }
        // DIA-3421: a protection wallet move is in effect only once the module lists the new one.
        if let Some(machine) = body["safe"].as_str().map(str::to_string)
            && let Some(guardian_move) =
                crate::guardian_move::read_status(&settings, &self.providers(), &machine).await
        {
            body["guardian_move"] = guardian_move;
        }
        // A watchdog that ran here and stopped (for example after this computer restarted) is said at
        // the session's first read, with its one step to start it again.
        if let Some(note) = self.protection_stopped_note() {
            body["protection_note"] = serde_json::json!(note);
            if let Some(machine) = body["safe"].as_str().map(str::to_string) {
                body["protection_restart"] = serde_json::json!({
                    "tool": "prepare_watchdog",
                    "args": {"safe": machine},
                });
            }
        }
        })
        .await;
        // `completion` is computed only for a rail about the Safe this status names, on either surface.
        let mut completion_for_this_safe = false;
        // Only protection is left on this Safe's rail (the wizard hand-over would send the agent
        // to the setup page for it).
        let mut protection_is_the_step = false;
        // The rail follows the Safe this status is about.
        let (rail_chain, rail_source) = crate::onboard::linear::rail_focus(
            args.chain.as_deref(),
            requested_source.as_deref(),
            body["safe"]
                .as_str()
                .and_then(|name| settings.machines.get_key_value(name))
                .filter(|(_, cfg)| cfg.safe != Address::ZERO)
                .map(|(name, cfg)| (name.as_str(), cfg.chain.as_str())),
        );
        // UI vs Chat first: always publish `ask_first` until a choice exists. On a true blank slate,
        // `next`/`current` are the surface question (before a Safe address). After chat is recorded, the
        // linear rail overrides every other `next` so the host cannot improvise a portal.
        // Its own state machine, off this status's poll frame (stack size).
        Box::pin(async {
            let recorded = crate::onboard::surface::load(&settings.state_dir());
            body["onboarding_access"] =
                serde_json::to_value(crate::onboard::access::decision(&settings.state_dir()))
                    .unwrap_or_default();
            body["onboarding_surface"] = serde_json::json!(recorded);
            body["requested_onboarding_surface"] =
                serde_json::json!(crate::onboard::surface::requested(&settings.state_dir()));
            let initial_chain = crate::onboard::surface::load_chain(&settings.state_dir());
            let initial_setup = !crate::onboard::setup_scope::any_set_up(&settings);
            let inputs_recorded = crate::kit_chain::SUPPORTED
                .iter()
                .chain(crate::kit_chain::EXISTING_SAFE_NETWORKS.iter())
                .any(|c| {
                    store
                        .get(
                            c.key,
                            crate::onboard::quick_setup::QuickSetupState::CollectInputs,
                        )
                        .ok()
                        .flatten()
                        .is_some()
                });
            // A chain recorded before the initial-setup boundary, with nothing
            // started on it, is no longer a choice: the picker shows again.
            let superseded = initial_setup
                && !inputs_recorded
                && initial_chain
                    .as_deref()
                    .is_some_and(|c| crate::kit_chain::initial_setup_availability(c).is_err());
            let initial_chain = if superseded {
                body["initial_chain_superseded"] = serde_json::json!(initial_chain);
                None
            } else {
                initial_chain
            };
            body["initial_setup"] = serde_json::json!(initial_setup);
            body["initial_chain"] = serde_json::json!(initial_chain);
            body["initial_chain_can_change"] = serde_json::json!(initial_setup && !inputs_recorded);
            // Only the initial quick-setup corridor owns the navigation lock.
            // An adopted/configured Safe must retain its existing console.
            body["initial_corridor"] = serde_json::json!(initial_setup || inputs_recorded);
            if recorded.is_none() {
                body["ask_first"] = crate::onboard::surface::ask_first_json(&settings.state_dir());
            }
            if recorded.is_none()
                && crate::onboard::surface::is_blank_slate(
                    &settings.machines,
                    &store,
                    settings.rpc_urls.keys(),
                )
                && !crate::onboard::surface::status_has_started_work(&body)
            {
                let next = crate::onboard::surface::blank_slate_next(&settings.state_dir());
                body["next"] = serde_json::json!(next);
                body["current"] = serde_json::json!("surface");
                body["current_stage_id"] = serde_json::json!("surface");
                body["summary"] = serde_json::json!(crate::onboard::linear::owner_line(
                    crate::onboard::linear::RailStep::Surface
                ));
            } else if recorded == Some(crate::onboard::surface::Surface::Wizard) {
                // A setup the wizard finished carries `completion` like a chat one does, so the status agrees with the page.
                let done = match crate::read_timing::timed(
                    "linear_facts",
                    self.linear_facts(
                        &settings,
                        &store,
                        &body,
                        recorded,
                        rail_chain.as_deref(),
                        rail_source.as_deref(),
                    ),
                )
                .await
                {
                    // Only a rail about the Safe this status names; with no Safe selected, or another Safe's rail, the
                    // wizard hand-over stays.
                    Ok(facts) => {
                        let same_safe = body["safe"]
                            .as_str()
                            .and_then(|name| settings.machines.get(name))
                            .is_some_and(|cfg| {
                                facts.safe == Some(cfg.safe)
                                    && crate::kit_chain::canonicalize(&cfg.chain) == facts.chain
                            });
                        let step = crate::onboard::linear::chat_next(&facts).step;
                        protection_is_the_step = same_safe
                            && step == crate::onboard::linear::RailStep::PrepareWatchdog;
                        same_safe && crate::onboard::linear::completion_due(step)
                    }
                    Err(_) => false,
                };
                if done {
                    body["current"] = serde_json::json!("free_complete");
                    completion_for_this_safe = true;
                } else {
                    body["next"] = serde_json::json!(crate::onboard::surface::wizard_next_for(
                        &settings.state_dir()
                    ));
                }
            } else if initial_setup && initial_chain.is_none() && !inputs_recorded {
                let earlier = body["initial_chain_superseded"]
                    .as_str()
                    .map(|c| {
                        format!(
                            "{} was selected earlier and nothing was started on it. ",
                            crate::kit_chain::display_name(c)
                        )
                    })
                    .unwrap_or_default();
                body["next"] = serde_json::json!(format!(
                    "{earlier}{}",
                    crate::onboard::surface::choose_chain_next()
                ));
                body["current"] = serde_json::json!("initial_chain");
            } else if initial_setup
                && initial_chain
                    .as_deref()
                    .is_some_and(|chain| crate::kit_chain::new_safe_support(chain).is_err())
            {
                body["next"] = serde_json::json!(crate::onboard::surface::existing_chain_next(
                    initial_chain.as_deref().unwrap()
                ));
                body["current"] = serde_json::json!("existing_safe");
            } else if recorded == Some(crate::onboard::surface::Surface::Chat)
                && initial_setup
                && inputs_recorded
                && let Some(chain) = initial_chain.as_deref()
                && crate::kit_chain::initial_setup_availability(chain).is_err()
            {
                // A non-Base setup started before the boundary resumes as it was.
                body["next"] = serde_json::json!(format!(
                    "Resuming your saved {} setup. {}",
                    crate::kit_chain::display_name(chain),
                    crate::onboard::linear::keystore_next()
                ));
            } else if recorded == Some(crate::onboard::surface::Surface::Chat) {
                let facts = crate::read_timing::timed(
                    "linear_facts",
                    self.linear_facts(
                        &settings,
                        &store,
                        &body,
                        recorded,
                        rail_chain.as_deref(),
                        rail_source.as_deref(),
                    ),
                )
                .await?;
                let confirmed = body["safe"]
                    .as_str()
                    .and_then(|name| self.subscription_payer(name).ok())
                    .is_some_and(|payer| {
                        crate::onboard::subscription_consent::picture(
                            &settings.state_dir(),
                            &payer,
                            chrono::Utc::now().timestamp(),
                        )["confirmed"]
                            == true
                    });
                let venue_packages = body["safe"].as_str().is_some_and(|machine| {
                    self.inner
                        .packages
                        .list(machine)
                        .ok()
                        .is_some_and(|packages| {
                            crate::onboard::corridor::selection_requires_mandate(
                                packages.iter().map(|p| &p.manifest),
                                &self.fleet_chain_ids(),
                            )
                        })
                });
                crate::onboard::linear::apply_chat_upgrade_rail(
                    &mut body,
                    &facts,
                    confirmed,
                    venue_packages,
                );
                // On add-network, whether signed limits are active and do not name this network's Safe yet, so the
                // page knows a carry-over limits draft is owed.
                #[cfg(feature = "write")]
                if body["add_chain"].is_object() {
                    body["add_chain"]["mandate"] = self.add_chain_mandate_fact(&settings, &facts.chain);
                }
                completion_for_this_safe = body["safe"]
                    .as_str()
                    .and_then(|name| settings.machines.get(name))
                    .is_some_and(|cfg| {
                        facts.safe == Some(cfg.safe)
                            && crate::kit_chain::canonicalize(&cfg.chain) == facts.chain
                    });
            }
            Ok::<(), McpError>(())
        })
        .await?;
        // Approval navigation is gated by the same installed package set as
        // the corridor. A chain-confirmed proposer alone cannot make a batch.
        let focus_chain = args.chain.as_deref().map(crate::kit_chain::canonicalize);
        // An explicit same-chain Safe remains the target even when another
        // configured Safe sorts first. A source Safe on a different chain
        // still permits the add-chain destination to supply batch readiness.
        let preferred_target = requested_source
            .as_deref()
            .or_else(|| body["safe"].as_str())
            .and_then(|name| settings.machines.get_key_value(name))
            .filter(|(_, cfg)| {
                focus_chain
                    .as_ref()
                    .is_none_or(|chain| crate::kit_chain::canonicalize(&cfg.chain) == *chain)
            });
        // Where the name came from, so a surface adopts only the Safe being set up. `setup_target`: the
        // requested or default Safe; `add_chain_destination`: the configured Safe on this network at the
        // requested source's address; `single_deployed`: a guess from a chain-only read (the network's only
        // deployed Safe), never adopted as-is.
        let on_focus = |cfg: &crate::settings::MachineConfig| {
            focus_chain
                .as_ref()
                .is_some_and(|chain| crate::kit_chain::canonicalize(&cfg.chain) == *chain)
        };
        let deployed_on_focus = |cfg: &crate::settings::MachineConfig| {
            cfg.safe != Address::ZERO && cfg.module != Address::ZERO && on_focus(cfg)
        };
        let placeholder_on_focus = (placeholder_chain.is_some()
            && placeholder_chain == focus_chain)
            || settings
                .machines
                .values()
                .any(|cfg| cfg.safe == Address::ZERO && on_focus(cfg));
        // The add-a-network destination from the network's source-bound record and its Safe-deployed
        // receipt, never from an address or a count.
        let recorded = focus_chain
            .as_deref()
            .and_then(|chain| crate::onboard::setup_scope::recorded_destination(&settings, chain))
            .filter(|(_, id)| {
                // A requested source matches by name, address and chain id, as the page does.
                requested_source.as_deref().is_none_or(|source| {
                    settings.machines.get(source).is_some_and(|cfg| {
                        id.source_safe.as_deref() == Some(source)
                            && id.source_address == Some(cfg.safe)
                            && id.source_chain_id.is_some()
                            && id.source_chain_id == crate::chain::chain_id_for(&cfg.chain)
                    })
                })
            });
        let mut add_chain_source: Option<serde_json::Value> = None;
        let (batch_target, machine_source) = if preferred_target.is_some() {
            // A DEFAULT context is not named while a setup placeholder is on the network; an explicit request still is.
            if requested_source.is_none() && placeholder_on_focus {
                (None, "setup_target")
            } else {
                (
                    preferred_target.filter(|(_, cfg)| {
                        cfg.safe != Address::ZERO && cfg.module != Address::ZERO
                    }),
                    "setup_target",
                )
            }
        } else if let Some((name, id)) = &recorded {
            add_chain_source = Some(serde_json::json!({
                "safe": id.source_safe,
                "address": id.source_address.map(|a| a.to_checksum(None)),
                "chain_id": id.source_chain_id,
            }));
            (
                settings.machines.get_key_value(name.as_str()),
                "add_chain_destination",
            )
        } else if let Some(source_cfg) = requested_source
            .as_deref()
            .and_then(|name| settings.machines.get(name))
        {
            // An agent named the source and no setup record exists here (an
            // existing Safe the owner configured on this network): the
            // configured Safe at the source's address, labelled as the address
            // match it is. The owner page never adopts it.
            (
                settings
                    .machines
                    .iter()
                    .find(|(_, cfg)| deployed_on_focus(cfg) && cfg.safe == source_cfg.safe),
                "same_address",
            )
        } else if placeholder_on_focus {
            // A setup's own Safe is still a placeholder on this network.
            (None, "setup_target")
        } else {
            let mut deployed = settings
                .machines
                .iter()
                .filter(|(_, cfg)| deployed_on_focus(cfg));
            let first = deployed.next();
            // Only a network's ONLY deployed Safe can be named from a
            // chain-only read, and only as a guess.
            if deployed.next().is_some() {
                (None, "single_deployed")
            } else {
                (first, "single_deployed")
            }
        };
        // Its own state machine: this section's many temporaries would otherwise sit in this status's poll frame.
        // When the execution check's chain reads went unanswered, whether setup finished is not known; the
        // reason is "busy" only for a rate limit or a timeout.
        let mut execution_unread: Option<&'static str> = None;
        // The live root this call already read, so the protection verdict below does not ask the network again.
        let mut batch_live_root: Option<alloy::primitives::B256> = None;
        Box::pin(async {
        if let Some((machine, cfg)) = batch_target {
            let setup_plan = crate::onboard::setup_plan::resolve(&settings.state_dir(), &cfg.chain)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
            let readiness = self.onboarding_package_readiness(machine)?;
            let missing = &readiness.missing_packages;
            let composed_root = crate::read_timing::timed(
                "composed_root",
                crate::onboard::latest_composed_root(&settings.state_dir(), machine),
            )
            .await;
            // The next batch installs a first root only over a live root read as zero; unreadable is not zero.
            // The live root, whether the module is enabled, whether the operator is authorised and the Safe's
            // owner wallets are each read once and shared within this call; unreadable is `None`.
            let batch_operator = cfg.read_operator(self.signer_operator());
            let batch_provider = self.providers().get(&cfg.chain).ok().cloned();
            // Whether a failed read was the network being busy (rate limited or timed out), from the error's structure.
            let mut busy_failure = false;
            let (live_root, module_enabled, operator_authorised, owners) =
                crate::read_timing::timed("batch_reads", async {
                    let Some(provider) = batch_provider.as_ref() else {
                        return (None, None, None, None);
                    };
                    use crate::chain::module::{IMakinaXModule, ISafe};
                    let safe_contract = ISafe::new(cfg.safe, provider);
                    let module_contract = IMakinaXModule::new(cfg.module, provider);
                    let enabled_call = safe_contract.isModuleEnabled(cfg.module);
                    let owners_call = safe_contract.getOwners();
                    let mut busy = |e: &alloy::contract::Error| {
                        busy_failure |= crate::watchdog_runtime::transport_error_in(e)
                            .is_some_and(crate::watchdog_runtime::busy);
                    };
                    // One at a time on the endpoint. The root as `fetch_onchain_root` reads it (a module with no code
                    // reads zero), keeping the call's own error.
                    let root = match module_contract.allowedInstrRoot().call().await {
                        Ok(root) => Ok(root),
                        Err(e) => match alloy::providers::Provider::get_code_at(provider, cfg.module).await {
                            Ok(code) if code.is_empty() => Ok(alloy::primitives::B256::ZERO),
                            _ => {
                                busy(&e);
                                Err(())
                            }
                        },
                    };
                    let enabled = enabled_call.call().await.inspect_err(&mut busy);
                    // A module still in the owner's setup batch has no code yet, so no operator: "not yet", not unread.
                    let op = match batch_operator {
                        Some(operator) => Some(
                            crate::onboard::quick_setup::operator_now_or_not_yet(
                                provider,
                                &settings.state_dir(),
                                &cfg.chain,
                                cfg.safe,
                                cfg.module,
                                operator,
                            )
                            .await
                            .inspect_err(&mut busy)
                            .ok(),
                        ),
                        None => None,
                    };
                    let owners = if batch_operator.is_some() && !cfg.safe.is_zero() {
                        Some(owners_call.call().await.ok())
                    } else {
                        None
                    };
                    (root.ok(), Some(enabled.ok()), op, owners)
                })
                .await;
            batch_live_root = live_root;
            let live_root_zero = live_root == Some(alloy::primitives::B256::ZERO);
            // A first root outside the selection is "not composed yet", not a selection the owner has to
            // revisit, so the wizard prepares again (and that preparation composes exactly the selection).
            let stale_first_root = first_root_outside_selection(
                &settings.state_dir(),
                machine,
                live_root_zero && composed_root.is_some(),
                setup_plan.as_ref(),
                composed_root.as_ref().map(|(_, root)| *root),
            )
            .is_some();
            // Packages that are selected but not installed yet are preparation, which the setup run does: not a
            // selection error. `packages_ready` stays false and generation still refuses until they are installed.
            let selection_error = if readiness.error.is_some() && !readiness.only_needs_install {
                readiness.error.clone()
            } else if stale_first_root {
                None
            } else if cfg.rootfile.is_none()
                && let Some(plan) = &setup_plan
                && plan.package_ids.iter().any(|id| {
                    matches!(
                        id.as_str(),
                        "dialectic/erc20-transfers" | "dialectic/gas-top-up"
                    )
                })
                && let Some((_, root)) = &composed_root
            {
                match crate::compose::load_caliber_for_root(&settings.state_dir(), machine, &format!("{root:?}")) {
                    Some(preimage) => crate::onboard::initial_permissions::validate(
                        &settings.state_dir(), &cfg.chain, plan, &preimage.doc, cfg.safe,
                        cfg.read_operator(self.signer_operator()),
                        crate::settings::guardian_address_for(cfg, &settings.state_dir()).map(|g| g.address),
                    ).err(),
                    None => Some("The initial root has no stored permission preimage. Recompose the selected packages.".into()),
                }
            } else {
                None
            };
            let composed = composed_root.is_some()
                && !stale_first_root
                && selection_error.is_none()
                && crate::onboard::latest_compose_attempt(&settings.state_dir(), machine)
                    == crate::onboard::ComposeAttempt::Composed;
            // After a withdrawal the permissions in force are the ones to compare with, not the
            // composition the owner withdrew.
            #[cfg(feature = "write")]
            let kept_root = self.root_kept_by_withdrawal(machine, live_root);
            #[cfg(not(feature = "write"))]
            let kept_root: Option<alloy::primitives::B256> = None;
            let expected_root = kept_root.or(composed_root.map(|(_, root)| root));
            let configuration_only = crate::chain::chain_id_for(&cfg.chain).is_some_and(|id| {
                crate::packages::configuration_only(
                    &crate::packages::setup_scoped(
                        &self.inner.packages.list(machine).unwrap_or_default(),
                        setup_plan.as_ref().map(|p| p.package_ids.as_slice()),
                        cfg.rootfile.is_some(),
                    ),
                    id,
                )
            });
            let first_selection_open = self.first_selection_open(machine, cfg, live_root);
            let execution_confirmed = match (module_enabled, operator_authorised) {
                (Some(enabled), Some(op)) => {
                    if crate::packages::configuration_only_execution_confirmed(
                        configuration_only,
                        setup_plan.is_some(),
                        missing.is_empty(),
                        enabled,
                        op,
                    ) {
                        true
                    } else if let Some(expected) = expected_root {
                        setup_plan.is_some()
                            && missing.is_empty()
                            && (composed || kept_root.is_some())
                            && expected != alloy::primitives::B256::ZERO
                            && live_root == Some(expected)
                            && enabled == Some(true)
                            && op == Some(true)
                    } else {
                        false
                    }
                }
                _ => false,
            };
            execution_unread = (!execution_confirmed
                && (module_enabled.flatten().is_none()
                    || operator_authorised == Some(None)
                    || (expected_root.is_some() && live_root.is_none())))
            .then(|| {
                if batch_provider.is_none() {
                    super::gas_health::PROTECTION_NO_CONNECTION
                } else if busy_failure {
                    super::gas_health::PROTECTION_UNCHECKED
                } else {
                    super::gas_health::PROTECTION_SETUP_UNREAD
                }
            });
            let local_root_active = execution_confirmed
                && cfg.rootfile.is_some()
                && expected_root.is_some_and(|root| {
                    self.library_map(machine)
                        .ok()
                        .and_then(|m| m.get(machine.as_str()).map(|lib| lib.root()))
                        == Some(root)
                })
                && !self.inner.unrooted.read().unwrap().contains_key(machine);
            let exact_key = self.inner.credentials.key_for_safe("dialectic", cfg.safe);
            let credential_read = self.inner.credentials.read_for_safe("dialectic", cfg.safe);
            let credential_saved = exact_key.is_some();
            // Ownership handoff, typed from receipts, the last broadcast record
            // and a live owner read; never from the stop sentence.
            let ownership_receipt = store
                .get(
                    &cfg.chain,
                    crate::onboard::quick_setup::QuickSetupState::OwnershipTransferred,
                )
                .ok()
                .flatten();
            let started_here = store
                .get(
                    &cfg.chain,
                    crate::onboard::quick_setup::QuickSetupState::CollectInputs,
                )
                .ok()
                .flatten()
                .is_some();
            let mut last_broadcast = crate::onboard::last_run::read(&store, &cfg.chain)
                .and_then(|l| l.broadcast)
                .filter(|b| b.step == "ownership_transferred");
            let provider = self
                .inner
                .providers
                .read()
                .unwrap()
                .get(&cfg.chain)
                .ok()
                .cloned();
            // A recorded hash is a question the chain can answer now; the
            // sidecar is only what the executor saw inside its wait window.
            if let (Some(rec), Some(p)) = (last_broadcast.as_mut(), provider.as_ref())
                && rec.state == "unconfirmed"
                && let Some(hash) = rec
                    .tx_hash
                    .as_deref()
                    .and_then(|h| h.parse::<alloy::primitives::B256>().ok())
                && let Ok(Some(receipt)) = crate::read_timing::timed(
                    "ownership_tx_receipt",
                    alloy::providers::Provider::get_transaction_receipt(p, hash),
                )
                .await
            {
                rec.state = if receipt.status() {
                    "confirmed".into()
                } else {
                    "reverted".into()
                };
            }
            let owner_read = match (owners.clone().flatten(), batch_operator) {
                (Some(owners), Some(operator)) => Some((
                    owners.contains(&operator),
                    owners.iter().filter(|o| **o != operator).count(),
                )),
                _ => None,
            };
            let operator_is_owner = owner_read.map(|(is_owner, _)| is_owner);
            let human_owner_count = owner_read.map(|(_, humans)| humans);
            let handoff = serde_json::json!({
                "state": handoff_state(
                    ownership_receipt.is_some(),
                    started_here,
                    last_broadcast.as_ref(),
                    operator_is_owner,
                ),
                "tx_hash": last_broadcast.as_ref().and_then(|b| b.tx_hash.clone()),
                "observed_at_unix": last_broadcast.as_ref().map(|b| b.at_unix),
                "operator_is_owner": operator_is_owner,
                "human_owner_count": human_owner_count,
            });
            // A rail that has already reached the end of the working kit (chat, or a wizard that finished) is
            // not sent back to a setup step here; the completion check below decides. The steps after the owner
            // batch (guardian gas, protection, the deposit) belong to the rail as well.
            let rail_done = matches!(
                body["current"].as_str(),
                Some(
                    "free_complete"
                        | "aha_deposit"
                        | "fund_guardian"
                        | "prepare_watchdog"
                        | "paid_upgrade"
                )
            );
            // The chat rail owns owner export (it branches on it itself); this override is only for a status
            // that no chat rail speaks for.
            let chat_rail = body["rail"]["surface"] == "chat";
            if !rail_done
                && !chat_rail
                && setup_plan.as_ref().is_some_and(|p| {
                    p.proposal_transport
                        == crate::onboard::setup_plan::ProposalTransport::OwnerExport
                })
            {
                crate::onboard::linear::set_cursor(
                    &mut body,
                    if execution_confirmed {
                        "selected_package_setup_complete"
                    } else if missing.is_empty() && composed {
                        "owner_batch"
                    } else {
                        "prepare_selected_packages"
                    },
                    Some(if execution_confirmed {
                        "Selected-package setup is confirmed on chain. Review the package's action and risk requirements before execution; this does not assert off-chain settlement or trading readiness."
                    } else {
                        "Prepare the selected signed packages, generate_onboarding_batch, and have the user import and execute the exported batch. No Safe-service proposer is required or registered. Recheck get_onboarding_status after execution."
                    }),
                    None,
                );
            }
            // Packages merely not installed yet are preparation, which the setup run does: not an error.
            if !rail_done
                && !execution_confirmed
                && !readiness.only_needs_install
                && let Some(error) = &readiness.error
            {
                crate::onboard::linear::set_cursor(
                    &mut body,
                    "prepare_selected_packages",
                    Some(error),
                    None,
                );
            }
            // A configuration-only Safe has NO rootfile to activate, so `local_root_active` is false forever;
            // `current` is deliberately not overridden in that case, and neither is a rail step after the owner
            // batch (guardian gas, protection).
            if execution_confirmed && !local_root_active {
                if configuration_only {
                    if !rail_done {
                        body["next"] = serde_json::json!(
                            "Owner execution is confirmed, and this Safe is COMPLETE for what is installed: every installed package declares no positions on this chain, so there is NO instruction root to activate and none should be composed — an empty root would satisfy a message, not a need. The module is enabled and configured; it governs nothing, and the agent is authorised for nothing, until a package WITH positions on this chain is installed and composed. `verify_setup` checks the configuration that is live."
                        );
                    }
                } else {
                    // `safe` named, so the run is not refused for a missing scope.
                    crate::onboard::linear::set_cursor(
                        &mut body,
                        "finalize_setup",
                        Some(&format!(
                            "Owner execution is confirmed. Run run_quick_setup for this chain with safe=`{machine}` to verify and activate the exact reviewed local rootfile, then verify_setup. No new owner transaction is needed."
                        )),
                        None,
                    );
                }
            }
            // Once the reviewed root is active (or none is owed), the quick-setup picture's `complete` names verify_setup.
            if execution_confirmed
                && (local_root_active || configuration_only)
                && body["quick_setup"][cfg.chain.as_str()]["next"]["kind"] == "complete"
            {
                body["quick_setup"][cfg.chain.as_str()]["next"]["next_action"] = serde_json::json!(
                    crate::onboarding_quick_setup::COMPLETE_NEXT_ACTIVE
                );
            }
            // The key is free; there is no payment to settle.
            let credential_payment: Option<serde_json::Value> = None;
            let settlement_pending = false;
            let credential = serde_json::json!({
                "state": credential_state(
                    &credential_read,
                    self.inner
                        .credentials
                        .curator_credential(crate::packages::catalog::FEED_CURATOR)
                        .is_some(),
                    settlement_pending,
                ),
                "unreadable_reason": match &credential_read {
                    crate::credentials::CredentialRead::Unreadable(why) => Some(why.clone()),
                    _ => None,
                },
                "scope": exact_key.as_ref().map(|k| match k.scope {
                    crate::credentials::KeyScope::Exact => "exact",
                    crate::credentials::KeyScope::LegacyUnscoped => "legacy_unscoped",
                }),
                "checked_safe": cfg.safe.to_checksum(None),
                "curator": "dialectic",
                "issuance_unavailable": crate::credentials::unavailable_on_chain_notice(&cfg.chain),
            });
            // A key request the service refused for good (or for the country) is still the stop while
            // packages are needed and the key is missing; a pending or failed handoff outranks it.
            #[cfg(feature = "write")]
            let key_stop = self.remembered_credential_stop(machine);
            #[cfg(not(feature = "write"))]
            let key_stop: Option<(serde_json::Value, String)> = None;
            // Chat reads the same typed facts the wizard dispatches on: a pending or failed handoff outranks package preparation.
            match handoff["state"].as_str() {
                Some("broadcast_unconfirmed") => {
                    crate::onboard::linear::set_cursor(&mut body, "ownership_transfer_pending", None, None);
                    body["next"] = serde_json::json!(format!(
                        "The ownership transfer {} was sent and is not confirmed yet. Wait for the network and check get_onboarding_status again; do not send it again and do not request a credential yet.",
                        handoff["tx_hash"].as_str().unwrap_or("transaction")
                    ));
                }
                Some("reverted") => {
                    crate::onboard::linear::set_cursor(&mut body, "ownership_transfer_reverted", None, None);
                    body["next"] = serde_json::json!(
                        "The ownership transfer mined and reverted, so the Safe's owner wallets did not change and nothing else was sent. Tell the user, and only when they confirm, run run_quick_setup for this chain to send a fresh transfer; the retry spends gas."
                    );
                }
                Some("unknown") => {
                    crate::onboard::linear::set_cursor(&mut body, "ownership_unverified", None, None);
                    body["next"] = serde_json::json!(
                        "The Safe's current owner wallets could not be confirmed and no transfer record exists. Check get_onboarding_status again before any transfer; nothing is sent until the owner wallets are read."
                    );
                }
                // Credential facts steer chat only while packages are still needed; a prepared setup is not blocked by them.
                Some("confirmed") | Some("not_applicable")
                    if credential["state"] == "unreadable" && !missing.is_empty() =>
                {
                    crate::onboard::linear::set_cursor(&mut body, "credential_unreadable", None, None);
                    body["next"] = serde_json::json!(
                        "A saved credential file for this Safe could not be read. Restore it from the user's backup or have the user register the key again privately; do not request a quote or a payment while it is unreadable."
                    );
                }
                Some("confirmed") | Some("not_applicable")
                    if credential["state"] == "legacy_unscoped" && !missing.is_empty() =>
                {
                    crate::onboard::linear::set_cursor(&mut body, "credential_legacy_unscoped", None, None);
                    body["next"] = serde_json::json!(
                        "A credential from an earlier release is saved without a Safe binding and is unsupported. Have the user register a scoped key privately with orbit-mcp register-api-key --curator dialectic --safe <their Safe address>; do not reuse the old key, request a quote or pay."
                    );
                }
                Some("confirmed") | Some("not_applicable")
                    if matches!(
                        credential["state"].as_str(),
                        Some("missing") | Some("wrong_safe_only")
                    ) && credential["issuance_unavailable"].is_string()
                        && !missing.is_empty() =>
                {
                    crate::onboard::linear::set_cursor(&mut body, "credential_unavailable_on_chain", None, None);
                    // Every catalog read needs a Safe-bound key, free tier included, so the way through is a credential
                    // for this Safe's address, registered on Base; the issuance sentence rides in `detail`.
                    body["next"] = serde_json::json!(
                        "Package access for this Safe is issued on Base and this Safe has no key yet. For an Orbit-deployed Safe, set up Base for it; otherwise register a Safe-bound key for this address. Nothing was paid."
                    );
                    body["detail"] = credential["issuance_unavailable"].clone();
                }
                // The same step and sentence the setup run gave, never a way back into the packages that
                // need the key.
                Some("confirmed") | Some("not_applicable")
                    if key_stop.is_some()
                        && matches!(
                            credential["state"].as_str(),
                            Some("missing") | Some("wrong_safe_only")
                        )
                        && !missing.is_empty() =>
                {
                    if let Some((step, next)) = key_stop {
                        body["credential_step"] = step;
                        body["next"] = serde_json::json!(next);
                    }
                }
                _ => {}
            }
            let can_generate = crate::packages::can_generate_owner_batch(
                setup_plan.is_some(),
                missing.is_empty(),
                composed,
                configuration_only,
            );
            // The typed limits facts the owner page routes on (see `setup_mandate_route`). The read-only build
            // has no policy engine, so only `required` is known there.
            #[cfg(feature = "write")]
            let mandate_route = self.setup_mandate_route(machine, cfg);
            #[cfg(not(feature = "write"))]
            let mandate_route = serde_json::json!({
                "required": self.setup_limits_owed(machine, cfg),
                "drafted": null, "pending_proposal": null, "answers_needed": null,
            });
            // The owner's reason for the limits step, served only when the selection has an optional package
            // (one copy), and only while the first setup is still in progress. Read from the installed packages
            // too when the plan names none, so a Safe that owes limits always gets its reason.
            let first_done = self.first_setup_complete(machine, cfg);
            if !first_done {
                self.copy_source_wait_later(&settings, machine, &cfg.chain).await;
            }
            // Read once, so the wait and where it came from belong together.
            let saved_wait = crate::chain::chain_id_for(&cfg.chain)
                .and_then(|id| crate::setup::cooldowns::load_with_source(&settings.state_dir(), id));
            let mandate_why = setup_plan
                .as_ref()
                .and_then(|p| crate::onboard::optional_packages::why_while_setting_up(first_done, &p.package_ids))
                .or_else(|| {
                    (mandate_route["required"] == true)
                        .then(|| {
                            let installed: Vec<String> = self
                                .inner
                                .packages
                                .list(machine)
                                .unwrap_or_default()
                                .into_iter()
                                .map(|p| p.package_id)
                                .collect();
                            crate::onboard::optional_packages::why_while_setting_up(first_done, &installed)
                        })
                        .flatten()
                });
            body["batch_prerequisites"] = serde_json::json!({
                "credential_payment": credential_payment,
                "machine": machine, "machine_source": machine_source, "add_chain_source": add_chain_source, "chain": cfg.chain, "safe_address": cfg.safe.to_checksum(None),
                "package_selection_confirmed": crate::onboard::setup_plan::selection_recorded(&settings.state_dir(), &cfg.chain).unwrap_or(false),
                "mandate_why": mandate_why,
                "mandate": mandate_route,
                // The wait between actions is the owner's choice (no default), and the owner batch refuses without
                // it. Served only during the first setup, so the page can ask it before generation; a finished Safe
                // is never handed a new question.
                // The perps package's market list, asked before generation like the wait.
                "perp_market_list": (!first_done).then(|| {
                    let installed: Vec<String> = self.inner.packages.list(machine).unwrap_or_default().into_iter().map(|p| p.package_id).collect();
                    let draft = crate::perp_markets::load(&settings.state_dir(), cfg.safe).ok().flatten();
                    let plan = setup_plan.as_ref().map(|p| p.package_ids.as_slice());
                    crate::perp_markets::list_step(plan, &installed, draft.as_ref())
                }).flatten(),
                "module_wait": (!first_done).then(|| serde_json::json!({
                    "chosen_seconds": saved_wait.as_ref().map(|(seconds, _, _)| seconds),
                    // Where it came from: `owner`, `care_level` or `source_safe` (copied, perhaps only just now).
                    "source": saved_wait.as_ref().map(|(_, source, _)| source),
                    // With `source_safe`: that Safe's name and network, as they were when it was copied.
                    "copied_from": saved_wait.as_ref().and_then(|(_, _, from)| from.as_ref()),
                    // Whether the page's own request can save a choice for this network.
                    "can_save": crate::chain::chain_id_for(&cfg.chain).is_some_and(crate::setup::cooldowns::can_save),
                    "question": crate::setup::cooldowns::QUESTION,
                    "options_seconds": crate::setup::cooldowns::OPTIONS_SECONDS,
                    "record_route": crate::setup::cooldowns::ROUTE,
                })),
                "setup_plan": setup_plan, "proposal_transport": setup_plan.as_ref().map(|p| p.proposal_transport).or_else(|| crate::kit_chain::network_by_key(&cfg.chain).filter(|n| n.tx_service_slug.is_none()).map(|_| crate::onboard::setup_plan::ProposalTransport::OwnerExport)),
                "credential_saved": credential_saved, "catalog_access_available": credential_saved || settings.packages.catalog_url.as_deref().is_some_and(|url| url.starts_with("file://")),
                "credential": credential, "handoff": handoff,
                // Null when the chain reads that decide it did not answer: "can't check right now", never "not done".
                "execution_confirmed": if execution_unread.is_some() { serde_json::Value::Null } else { serde_json::json!(execution_confirmed) },
                "first_setup_complete": if first_done || execution_unread.is_none() { serde_json::json!(first_done) } else { serde_json::Value::Null },
                "local_root_active": local_root_active,
                // An absent root is the finished state here, not a missing step; a reader must be able to tell those apart.
                "configuration_only": configuration_only,
                "first_selection_open": first_selection_open,
                "required_package_ids": readiness.required_package_ids,
                "missing_packages": missing, "unsupported_packages": readiness.unsupported_packages,
                "unselected_required_packages": readiness.unselected_required_packages,
                "packages_ready": readiness.ready,
                "composition_available": composed, "selection_error": selection_error,
                "can_generate": can_generate,
                "next": batch_prereq_next(can_generate, &mandate_route),
            });
            // An already prepared owner batch is not offered again (unreadable history: left as computed).
            // The read-only build never prepares an owner batch.
            #[cfg(feature = "write")]
            let review_exists =
                super::finalize_setup::initial_artifact_digest(&settings.state_dir(), machine, cfg)
                    .is_ok_and(|d| d.is_some());
            #[cfg(not(feature = "write"))]
            let review_exists = false;
            mark_existing_review(
                &mut body["batch_prerequisites"],
                review_exists,
                execution_confirmed,
            );
            // Once the FIRST setup is complete (the shared predicate `first_setup_complete`), a non-zero on-chain
            // root means a permission update, and the setup view never sends the agent to the first-setup path.
            // Before that, a non-zero root is the first setup's own batch and its "run_quick_setup … activate"
            // step is kept. An update from no permissions waits with the live root still zero; setup already ran,
            // so it is shown the same way.
            #[cfg(feature = "write")]
            let (first_setup_done, root_update_applies) =
                self.status_update_view(machine, cfg, live_root);
            #[cfg(not(feature = "write"))]
            let (first_setup_done, root_update_applies) = (
                self.first_setup_complete(machine, cfg),
                live_root.is_some_and(|r| r != alloy::primitives::B256::ZERO),
            );
            #[cfg(feature = "write")]
            let update_pending =
                first_setup_done && root_update_applies && self.root_update_pending(machine);
            #[cfg(not(feature = "write"))]
            let update_pending = false;
            // A withdrawn update never ran: what is confirmed then is the permissions it left in force.
            let update = match (update_pending, execution_confirmed && kept_root.is_none()) {
                (false, _) => crate::onboard::root_update::RootUpdate::None,
                (true, false) => crate::onboard::root_update::RootUpdate::Waiting,
                (true, true) => crate::onboard::root_update::RootUpdate::Executed,
            };
            crate::onboard::root_update::status_override(
                &mut body,
                first_setup_done,
                root_update_applies,
                update,
            );
            // The waiting update's link and file, for Pending changes.
            #[cfg(feature = "write")]
            if update == crate::onboard::root_update::RootUpdate::Waiting
                && let Some(card) = self
                    .pending_root_update_card(
                        machine,
                        execution_unread.is_none() && live_root.is_some(),
                    )
                    .await
            {
                // An update that can't run any more (item 100), or was withdrawn, is no longer the
                // next step.
                if card["state"] != "waiting" {
                    body["batch_prerequisites"]["next"] = card["next"].clone();
                    body["next"] = card["next"].clone();
                }
                body["batch_prerequisites"]["root_update"] = card;
            }
            // The hourly check (DIA-5424; owner: "yes ask once at setup"): once the first setup is
            // done, until the routine has run once.
            #[cfg(feature = "write")]
            if first_setup_done
                && super::routine_check::load(&self.settings().state_dir()).count == 0
            {
                body["hourly_check"] = serde_json::json!({
                    "ask_once": super::routine_check::ASK_ONCE,
                    "on_yes": super::routine_check::ON_YES,
                });
            }
            if setup_plan.as_ref().is_some_and(|plan| {
                plan.proposal_transport
                    == crate::onboard::setup_plan::ProposalTransport::OwnerExport
            }) && new_setup_handoff_pending(&store, &cfg.chain, cfg.safe, &body["quick_setup"])
            {
                // This final gate also outranks package-readiness overlays. A stage whose artifact exists on chain is
                // never active again; an unfinished owner handoff is a later stage than deployment, and only a Safe
                // that does not exist yet is at `deploy`. "Deployed" is the Safe's own code (a read of it answered)
                // or this computer's SafeDeployed receipt, never the module's enablement, which only the owner's
                // setup batch turns on.
                let safe_answered = owners.as_ref().is_some_and(|o| o.is_some())
                    || module_enabled.is_some_and(|e| e.is_some());
                let safe_receipt = matches!(
                    store.get(&cfg.chain, crate::onboard::quick_setup::QuickSetupState::SafeDeployed),
                    Ok(Some(r)) if r.actual == Some(cfg.safe)
                );
                let deployed = cfg.safe != Address::ZERO && (safe_answered || safe_receipt);
                // An ownership read that did not answer is a wait, not a task.
                let ownership_unread = body["quick_setup"][cfg.chain.as_str()]["steps"]
                    .as_array()
                    .and_then(|steps| {
                        steps.iter().find(|step| step["state"] == "ownership_transferred")
                    })
                    .is_some_and(|step| step["verdict"] == "unknown");
                let stage = if !deployed {
                    "deploy"
                } else if ownership_unread {
                    "ownership_unverified"
                } else {
                    "ownership_transfer"
                };
                let next = match stage {
                    "deploy" => crate::onboard::linear::deploy_next(),
                    "ownership_unverified" => OWNERS_UNREAD_NEXT,
                    _ => crate::onboard::linear::ownership_transfer_next(),
                };
                crate::onboard::linear::set_cursor(
                    &mut body,
                    stage,
                    Some(next),
                    Some(match stage {
                        "deploy" => crate::onboard::linear::owner_line(
                            crate::onboard::linear::RailStep::Deploy,
                        ),
                        "ownership_unverified" => {
                            "Orbit couldn't check your Safe's owner wallets just now; it will check again."
                        }
                        _ => "Next: finish handing your Safe to the wallets you chose.",
                    }),
                );
                if body["rail"].is_object() {
                    body["rail"]["step"] = serde_json::json!(stage);
                }
                body["batch_prerequisites"]["can_generate"] = serde_json::json!(false);
                body["batch_prerequisites"]["next"] = serde_json::json!(next);
            }
        }
            Ok::<(), McpError>(())
        })
        .await?;
        // Its own state machine, off this status's poll frame (stack size).
        Box::pin(async {
        if let (Some(chain), Some(operator)) = (args.chain.as_deref(), self.signer_operator()) {
            let chain = crate::kit_chain::canonicalize(chain);
            body["operator_funding"] = crate::read_timing::timed(
                "operator_funding",
                self.remaining_operator_funding(&chain, operator, body["safe"].as_str()),
            )
            .await;
            crate::onboard::quick_setup::mark_added_network(
                &mut body["operator_funding"],
                &settings,
                &chain,
            );
            // Before a Safe is configured on this network, its address is known (owned by the owner's wallets).
            if body["safe"].is_null()
                && let Ok(p) = self.providers().get(&chain)
            {
                let seed = crate::onboard::quick_setup::recorded_seed(
                    &crate::onboard::quick_setup::Store::new(
                        settings.state_dir().join("quick-setup"),
                    ),
                    &chain,
                    operator,
                );
                let read = match &seed {
                    Ok(Some(seed)) => tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        crate::onboard::predicted_safe::predict(&p, seed),
                    )
                    .await
                    .unwrap_or_else(|_| Err("the network took too long".into())),
                    Ok(None) => Err("your wallets aren't recorded yet".into()),
                    Err(why) => Err(why.clone()),
                };
                // The address is shown for money only when Orbit can create the Safe now.
                let route_free = match crate::chain::chain_id_for(&chain) {
                    Some(id) => matches!(
                        crate::chain::module_factory::read_creation_route(p, id).await,
                        crate::chain::module_factory::CreationRoute::Free
                    ),
                    None => false,
                };
                let deployable = crate::onboard::predicted_safe::can_deploy_now(
                    &body["operator_funding"],
                    route_free,
                );
                let seed = seed.ok().flatten();
                let block =
                    crate::onboard::predicted_safe::block(&chain, read, seed.as_ref(), deployable);
                // Every address shown for money is remembered, and one that couldn't be recorded is not shown.
                let recorded = match (
                    seed.as_ref(),
                    block["address"].as_str().and_then(|a| a.parse().ok()),
                ) {
                    (Some(seed), Some(address)) => crate::onboard::predicted_safe::remember_shown(
                        &settings.state_dir(),
                        &chain,
                        address,
                        seed,
                        chrono::Utc::now().timestamp(),
                    )
                    .is_ok(),
                    _ => false,
                };
                body["predicted_safe"] =
                    crate::onboard::predicted_safe::keep_if_recorded(&chain, block, recorded);
            }
            crate::onboard::funding::align_chat_next(&mut body, &chain);
            // An approved spending plan with work left says so, so the agent runs it instead of asking for approvals.
            #[cfg(feature = "write")]
            if let Some(plan) = self.funding_plan_pointer() {
                body["spending_plan"] = plan;
            }
        }
        })
        .await;
        body["paid_plan"] = crate::onboard::subscribe::picture_for_safe(
            &settings.state_dir(),
            body["safe"]
                .as_str()
                .and_then(|name| settings.machines.get(name))
                .map(|cfg| cfg.safe),
        );
        #[cfg(feature = "write")]
        {
            // The backup never takes setup's `next`; completion asks for it (`completion_next_with_backup`).
            body["recovery_backup"] = crate::recovery::status(&settings.state_dir());
            // A saved operator wallet Orbit cannot unlock is named.
            body["operator_signer"] = serde_json::json!({
                "state": crate::onboard::operator_signer::state(
                    &settings.state_dir(),
                    &settings.signer,
                    self.signer_state().wallet.is_some(),
                ),
            });
        }
        if let Some((machine, cfg)) = batch_target {
            if body["batch_prerequisites"]["execution_confirmed"] == true
                && (body["batch_prerequisites"]["local_root_active"] == true
                    || body["batch_prerequisites"]["configuration_only"] == true)
            {
                body["protection"] = crate::read_timing::timed(
                    "protection",
                    self.protection_status_with_root(machine, batch_live_root),
                )
                .await;
            } else if let Some(reason) = execution_unread {
                // Never left out because a read went unanswered; it says it couldn't check, and why.
                body["protection"] =
                    super::gas_health::protection_unchecked(machine, cfg, reason);
            }
        }
        // Its own state machine, off this status's poll frame (stack size).
        Box::pin(async {
        if matches!(
            body["current"].as_str(),
            Some("free_complete" | "aha_deposit")
        ) && completion_for_this_safe
            && let Some(machine) = body["safe"].as_str().map(str::to_owned)
        {
            let summary = crate::read_timing::timed(
                "completion",
                tokio::time::timeout(
                    std::time::Duration::from_secs(15),
                    self.completion_summary(&machine),
                ),
            )
            .await;
            // `reason` is relayed, so it is plain; the check's own words are in `detail`.
            body["completion"] = match summary {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => serde_json::json!({
                    "ready": false,
                    "reason": "Orbit couldn't finish checking your setup yet.",
                    "detail": crate::redact::url(&e.message),
                }),
                Err(_) => serde_json::json!({
                    "ready": false,
                    "reason": "Orbit's setup check took too long; it will try again.",
                }),
            };
            if body["completion"]["ready"] != true {
                body["current"] = serde_json::json!("completion_unverified");
                body["summary"] =
                    serde_json::json!("Orbit hasn't confirmed your setup is complete yet.");
                body["next"] = serde_json::json!(
                    "Resolve the reported verification issue and check status again. Do not claim setup is complete."
                );
            } else {
                crate::onboard::linear::settle_completed_status(&mut body);
            }
        }
        })
        .await;
        // The price routes the last setup check found not set the way a package declares, named here as
        // health and verify_setup name them.
        if let Some(machine) = body["safe"].as_str().map(str::to_owned)
            && let Some(entry) = super::setup_tools::feed_route_health_entry(
                &machine,
                &self.feed_route_findings(&machine),
            )
        {
            body["feed_route_findings"] = entry;
        }
        crate::onboard::linear::settle_stage_cursor(&mut body, stage_cursor);
        // Whether the network this status is about answers on the endpoint a setup run uses (the first
        // configured one), however the status was scoped, so the owner page keys on a typed check.
        let reach_chain = args
            .chain
            .as_deref()
            .map(crate::kit_chain::canonicalize)
            .or_else(|| {
                body["safe"]
                    .as_str()
                    .and_then(|name| settings.machines.get(name))
                    .map(|cfg| crate::kit_chain::canonicalize(&cfg.chain))
            });
        let reachable = match &reach_chain {
            Some(chain) if early_reach_chain.as_ref() == Some(chain) => early_reach,
            Some(chain) => run_endpoint_reachable(&settings, chain).await,
            None => None,
        };
        if let Some(chain) = reach_chain
            && let Some(reachable) = reachable
        {
            body["rpc_reachable"] = serde_json::json!({"chain": chain, "reachable": reachable});
        }
        body["rpc_usage"] = self.rpc_usage_report();
        // The remembered key stop rides along only while it is what `next` says: a more specific
        // step set after it (an ownership check that didn't answer, say) leaves no stale step behind.
        #[cfg(feature = "write")]
        if let Some(step) = body.get("credential_step").filter(|s| !s.is_null()).cloned() {
            if body["next"]
                != super::credential_tools::credential_setup_step::credential_next(&step).as_str()
            {
                if let Some(map) = body.as_object_mut() {
                    map.remove("credential_step");
                }
            } else if let Some(sentence) = step["reason"].as_str().filter(|s| !s.trim().is_empty())
            {
                // `next` says stop, so the line the agent relays says the same: the owner's
                // sentence for the stop, never "Next: install your setup packages."
                body["summary"] = serde_json::json!(sentence);
            }
        }
        // A stopped watchdog is the real step when nothing else is left, or while the owner
        // wallets read is only a wait: `next` names prepare_watchdog, never "Nothing needs doing"
        // or the setup page.
        protection_restart_next(&mut body, protection_is_the_step);
        // A wallet that can't be used holds the name a new one needs: no setup step on that network
        // can go ahead, so its packages aren't offered.
        // A status about a wallet that is set up keeps its own steps, except for another network.
        let about = body["safe"].as_str().and_then(|name| settings.machines.get(name));
        let target = args
            .chain
            .clone()
            .or_else(|| crate::onboard::surface::load_chain(&settings.state_dir()))
            .or_else(|| about.map(|cfg| cfg.chain.clone()));
        let working = about.is_some_and(|cfg| {
            crate::onboard::setup_scope::counts_as_set_up(&settings, cfg)
                && args.chain.as_deref().is_none_or(|c| {
                    crate::chain::chain_id_for(c) == crate::chain::chain_id_for(&cfg.chain)
                })
        });
        if let Some(words) = target
            .as_deref()
            .filter(|_| !working)
            .and_then(|chain| crate::onboard::setup_scope::name_taken(&settings, chain))
        {
            crate::onboard::setup_scope::hold_status(&mut body, &words);
        }
        // The access code comes before everything else.
        crate::access_code::apply_status(&settings, &mut body);
        // The tier the stored access code's perk includes, as the Curator's code check reported it when the
        // code was recorded; null when no code is stored or the check named none. The page offers that
        // tier's packages in first setup.
        body["access_code"]["perk_tier"] = serde_json::json!(
            crate::access_code::stored_code(&settings.state_dir())
                .and(crate::access_code::load(&settings.state_dir()).perk_tier)
        );
        // A connected wallet Orbit can't confirm as the user's: no step of it may ask for money.
        if body["safe"]
            .as_str()
            .is_some_and(|name| crate::onboard::connected_safe::not_confirmed(&settings, name))
        {
            crate::onboard::connected_safe::hold_status(
                &mut body,
                self.wallets_can_be_taken_out(),
            );
        }
        // What still stands between this wallet and working, in the words already behind each verdict.
        #[cfg(feature = "write")]
        self.add_protection_state(&mut body);
        #[cfg(feature = "write")]
        if let Some(readiness) = self.readiness_of(&body) {
            body["readiness"] = readiness;
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &body,
        ))]))
        })
        .await
    }

    #[tool(
        description = "NETWORK READ + LOCAL-STATE WRITE. The access code, the FIRST setup step while get_onboarding_status shows the access_code stage. Show the stage's `question` exactly as written, in a reply with nothing else: on a new install it is Orbit's Terms and the ask to send the access code; with the Terms already accepted it is \"Do you have an Orbit access code?\". If the owner's message already contains an access code, pass it here as they typed it (any case, with or without hyphens or the ORB- prefix) and do not ask. Sending the code after seeing the question is how the owner accepts the Terms: pass shown_terms_hash (ask_first.terms.text_hash) only when you showed the question before they sent the code, and their whole reply as terms_reply. Orbit records the acceptance only when the code is accepted; without shown_terms_hash it keeps the code and asks for the Terms next (terms.state terms_reply_needed). Never accept the Terms for the owner. Checks the code (it is not used up) and keeps an accepted one for when Orbit sets up the access key. Answers state accepted | needs_access_code | invalid | try_later | slow_down | country_not_supported with a plain `message` to relay; or an error whose data.code is residence_check_needed or residence_check_pending (the agent runs on a computer in the US): relay data.owner_words exactly, link included, wait for the owner to confirm their country, then call record_access_code again with the same arguments; on accepted continue setup from get_onboarding_status.next in the same turn. On country_not_supported relay `message` exactly and stop: do not ask for another access code and do not suggest a VPN or another country. Never repeat the code back in full: `access_code.masked` is the only form to show."
    )]
    pub(crate) async fn record_access_code(
        &self,
        Parameters(args): Parameters<super::RecordAccessCodeArgs>,
    ) -> Result<CallToolResult, McpError> {
        let settings = self.settings();
        let state_dir = settings.state_dir();
        // What the Terms notice rides on, read before the check changes it.
        let action = crate::terms::notice_action(&settings);
        // The code is checked first: only an accepted code records a Terms acceptance.
        let outcome = crate::access_code::check_and_record(
            &crate::feed::http_client_15s(),
            &crate::access_code::check_endpoint(),
            &state_dir,
            &args.access_code,
            crate::access_code::known_safe(&settings),
        )
        .await
        .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        if outcome.is_residence() {
            // Nothing is recorded (no code, no Terms): the same call is made again once the
            // owner has confirmed their country, and the kept ticket goes with it.
            return Err(record_access_code_residence(&settings));
        }
        if outcome == crate::access_code::CheckOutcome::CountryNotSupported {
            // The sentence and its stop alone: nothing asks for the Terms either.
            return Ok(CallToolResult::success(vec![Content::text(json_pretty(
                &record_access_code_body(&settings, outcome),
            ))]));
        }
        let mut body = record_access_code_body(&settings, outcome);
        if outcome != crate::access_code::CheckOutcome::Accepted {
            // As on the page: a code that isn't accepted records no acceptance, whatever came with it.
            if crate::terms::needed(&settings) {
                body["next"] = serde_json::json!(format!(
                    "{} {TERMS_NOT_RECORDED_NEXT}",
                    body["next"].as_str().unwrap_or_default()
                ));
            }
            return Ok(CallToolResult::success(vec![Content::text(json_pretty(
                &body,
            ))]));
        }
        let terms = terms_with_code(
            &state_dir,
            action,
            args.terms_reply.as_deref(),
            args.shown_terms_hash.as_deref(),
            chrono::Utc::now().timestamp(),
        );
        terms_answer(&settings, terms, &mut body);
        // The code is kept: what the owner is told is one plain sentence,
        // and what the agent does about it is in `next`.
        if body["terms"]["state"].is_string() && body["terms"]["state"] != "accepted" {
            body["terms"]["message"] = serde_json::json!(crate::terms::ONE_MORE_STEP);
            body["next"] = serde_json::json!(CODE_KEPT_TERMS_NEXT);
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &body,
        ))]))
    }

    #[tool(
        description = "LOCAL-STATE WRITE. Orbit's Terms, when get_onboarding_status shows the terms stage (or record_access_code answered terms.state terms_reply_needed). Not needed when the access code carried the acceptance (record_access_code answered terms.state accepted). Show the stage's question exactly as written (the Terms text and link), wait for the owner's own reply, and pass it whole as user_reply. Orbit records the acceptance only if the reply itself agrees (\"I accept\", \"I agree\", \"accepted\" or \"agreed\"; a question, a doubt or a bare \"yes\" does not count); never write it for the owner. Answers terms.state accepted | terms_reply_needed with a plain message to relay. Nothing is sent anywhere now; the acceptance is sent with the access key later."
    )]
    pub(crate) async fn record_terms_reply(
        &self,
        Parameters(args): Parameters<super::RecordTermsReplyArgs>,
    ) -> Result<CallToolResult, McpError> {
        let settings = self.settings();
        let result = crate::terms::accept_from_agent(
            &settings.state_dir(),
            crate::terms::VERSION,
            &crate::terms::text_hash(),
            &args.user_reply,
            chrono::Utc::now().timestamp(),
        );
        // An install that already holds its key posts the acceptance now (billing configured), not at its next mint.
        #[cfg(feature = "write")]
        if result.is_ok() {
            self.spawn_terms_flush();
        }
        let mut body = serde_json::json!({});
        terms_answer(&settings, Some(result), &mut body);
        body["next"] = serde_json::json!(if body["terms"]["state"] == "accepted" {
            "Relay terms.message, then continue in the same turn: if a paid checkout was waiting for the Terms, call start_checkout again with the same tier; otherwise call get_onboarding_status and follow its next."
        } else {
            "Relay terms.message, show the Terms question again exactly as written, and wait for the owner's own reply."
        });
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &body,
        ))]))
    }

    /// Whether this Orbit takes a connected wallet out again: before any limits, and never in the
    /// read-only build.
    pub(super) fn wallets_can_be_taken_out(&self) -> bool {
        #[cfg(feature = "write")]
        return self.never_governed();
        #[cfg(not(feature = "write"))]
        false
    }

    #[tool(
        description = "LOCAL-CONFIG WRITE + chain reads. Configure an EXISTING Safe into Orbit (Options 2/3): probes each chain for a Safe-shaped contract at the address (unreachable is reported as could-not-check, never as absent), enumerates the Safe's ENABLED modules on each chain and adopts the ONE that answers the makinaX interface (a supplied `module` is verified the same way; reachable + wrong ⇒ not written), then writes one `[safes.<chain>-safe]` block per chain into the config — appended to the existing file after a timestamped backup, or replacing `orbit-mcp init`'s zero-address placeholder in place — and hot-reloads. Refuses a safe already configured on that chain (names the block). Every probe and identification sentence is returned verbatim. Writes NO chain state and no secrets; `apply_config=false` reports without writing. Only a Safe that answers on the network is connected: anything else, or a network that can't be read, is refused and nothing is saved. The answer lists the wallet's approval keys (approval_keys): ask the user to check that they are their own. If Orbit already knows the user's approval key and it doesn't control the wallet, it is refused. If Orbit can't confirm the wallet is the user's (ownership not_confirmed), never give its address for sending money and never ask the user to fund it. BEFORE CONNECTING, tell the user: a connected wallet can be looked at, but Orbit can't be set up on it in this version (one this installation has Orbit's setup records for, set up here or with the state folder copied over, works as before); Quick Setup creates a new wallet that works with everything. Connect only if they still want it. A Safe without Orbit's module enabled is refused and nothing is saved: what works today is a new wallet from setup. Orbit's setup status will still list setup steps (keystores, owner batch) that can't be completed for it in this version, so don't start them. `disconnect=true` does the reverse for one wallet: read that parameter first, ask the user and name the wallet."
    )]
    pub(crate) async fn configure_safe(
        &self,
        Parameters(args): Parameters<ConfigureSafeArgs>,
    ) -> Result<CallToolResult, McpError> {
        // No first-setup step runs before the access code.
        crate::access_code::gate(&self.settings())?;
        if args.disconnect == Some(true) {
            #[cfg(feature = "write")]
            return self.disconnect_wallet(args).await;
            #[cfg(not(feature = "write"))]
            return Err(McpError::invalid_params(
                "This read-only Orbit can't take a wallet out of its list. Nothing was changed.",
                Some(serde_json::json!({"code": "read_only"})),
            ));
        }
        use crate::safe_config::{self as sc, ProbeOutcome};
        let safe = crate::owner_targets::parse_checksummed("safe", &args.safe)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        let checksummed = safe.to_checksum(None);
        let settings = self.settings();
        let apply = args.apply_config.unwrap_or(true);

        // The chain set: named, or derived by probing the built-ins.
        struct Pick {
            chain: String,
            rpc: String,
            rpc_source: &'static str,
            custom_rpc: Option<String>,
            module: Option<alloy::primitives::Address>,
        }
        let mut probes: Vec<serde_json::Value> = Vec::new();
        let mut picks: Vec<Pick> = Vec::new();
        // No network named: the wallet is connected where it can be used, and the rest is reported.
        let every_network = args.chains.is_none();
        match args.chains {
            None => {
                for chain in sc::BUILTIN_CHAINS {
                    if crate::kit_chain::new_setup_availability(chain).is_err()
                        && !settings.machines.values().any(|m| {
                            m.safe != Address::ZERO
                                && m.safe == safe
                                && crate::kit_chain::canonicalize(&m.chain)
                                    == crate::kit_chain::canonicalize(chain)
                        })
                    {
                        continue;
                    }
                    let rpc = settings
                        .rpc_urls
                        .get(chain)
                        .and_then(|e| e.list().into_iter().next())
                        .unwrap_or_else(|| sc::builtin_rpc(chain).expect("builtin").to_string());
                    sc::verify_observed_chain(&rpc, chain)
                        .await
                        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
                    let outcome = sc::probe_chain(&rpc, safe).await;
                    probes.push(serde_json::json!({
                        "chain": chain, "probe": outcome.describe(), "kind": outcome.kind(),
                    }));
                    if outcome == ProbeOutcome::Safe {
                        picks.push(Pick {
                            chain: chain.to_string(),
                            rpc,
                            rpc_source: "builtin",
                            custom_rpc: None,
                            module: None,
                        });
                    }
                }
                if picks.is_empty() {
                    return Err(McpError::invalid_params(
                        format!(
                            "no Safe-shaped contract at {checksummed} on any built-in chain — {} — name the chain(s) in `chains` (with `rpc` for one without a built-in endpoint); a chain that could not be checked is not a chain where the Safe is absent",
                            probes
                                .iter()
                                .map(|p| format!(
                                    "{}: {}",
                                    p["chain"],
                                    p["probe"].as_str().unwrap_or("")
                                ))
                                .collect::<Vec<_>>()
                                .join("; ")
                        ),
                        None,
                    ));
                }
            }
            Some(chains) => {
                if chains.is_empty() {
                    return Err(McpError::invalid_params(
                        "`chains` is empty — omit it to probe the built-in chains, or name at least one",
                        None,
                    ));
                }
                for mut c in chains {
                    // Written under the network's canonical name, whatever alias was passed.
                    c.chain = sc::config_chain_name(&c.chain, &settings);
                    if !settings.machines.values().any(|m| {
                        m.safe != Address::ZERO
                            && m.safe == safe
                            && crate::kit_chain::canonicalize(&m.chain)
                                == crate::kit_chain::canonicalize(&c.chain)
                    }) {
                        crate::kit_chain::new_setup_availability(&c.chain).map_err(|e| {
                            McpError::invalid_params(crate::redact::scrub(&e), None)
                        })?;
                    }
                    if picks.iter().any(|p| p.chain == c.chain) {
                        return Err(McpError::invalid_params(
                            format!("chain `{}` is named twice", c.chain),
                            None,
                        ));
                    }
                    // An RPC handed to Orbit is known to the scrub before any line can echo it.
                    if let Some(u) = c.rpc.as_deref() {
                        crate::redact::register_endpoint(
                            u,
                            Some(&format!(
                                "your {} endpoint",
                                crate::kit_chain::display_name(&c.chain)
                            )),
                        );
                    }
                    // The same rule as record_rpc_profile, before the address is asked anything
                    // or written: https, or plain http only to a node on this device.
                    if let Some(u) = c.rpc.as_deref() {
                        if crate::onboard::rpc_choice::is_plain_http_to_another_machine(u) {
                            return Err(McpError::invalid_params(
                                format!(
                                    "The supplied RPC URL {}",
                                    crate::onboard::rpc_choice::PLAIN_HTTP_REFUSED
                                ),
                                None,
                            ));
                        }
                        if !crate::onboard::rpc_choice::is_https_rpc_url(u) {
                            return Err(McpError::invalid_params(
                                "The supplied RPC URL is not an http(s) endpoint",
                                None,
                            ));
                        }
                    }
                    let (rpc, rpc_source) = match (&c.rpc, settings.rpc_urls.get(&c.chain)) {
                        (Some(u), _) => (u.clone(), "supplied"),
                        (None, Some(e)) => (
                            e.list().into_iter().next().unwrap_or_default(),
                            "configured",
                        ),
                        (None, None) => match sc::builtin_rpc(&c.chain) {
                            Some(u) => (u.to_string(), "builtin"),
                            None => {
                                return Err(McpError::invalid_params(
                                    format!(
                                        "chain `{}` has no built-in endpoint and no [rpc_urls] entry — supply `rpc`",
                                        c.chain
                                    ),
                                    None,
                                ));
                            }
                        },
                    };
                    let module = match &c.module {
                        Some(m) => Some(
                            crate::owner_targets::parse_checksummed(
                                &format!("module on {}", c.chain),
                                m,
                            )
                            .map_err(|e| {
                                McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                            })?,
                        ),
                        None => None,
                    };
                    sc::verify_observed_chain(&rpc, &c.chain)
                        .await
                        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
                    let outcome = sc::probe_chain(&rpc, safe).await;
                    probes.push(serde_json::json!({
                        "chain": c.chain, "probe": outcome.describe(), "kind": outcome.kind(),
                    }));
                    // Named by the caller, and still only a Safe is connected. A dry run reports.
                    if apply {
                        refuse_not_a_safe(&outcome, &checksummed, &c.chain)?;
                    }
                    let custom_rpc = match (rpc_source, &c.rpc) {
                        ("supplied", Some(u)) if !settings.rpc_urls.contains_key(&c.chain) => {
                            Some(u.clone())
                        }
                        _ => None,
                    };
                    picks.push(Pick {
                        chain: c.chain,
                        rpc,
                        rpc_source,
                        custom_rpc,
                        module,
                    });
                }
            }
        }

        // Already configured on that chain? If its module is still the zero-address placeholder, this call
        // SETS the module (the targeted line edit `complete_migration` uses, backup first) once identification
        // adopts or verifies one; otherwise refuse, naming the block.
        let mut placeholder_module: Vec<(String, String)> = Vec::new(); // (chain, name)
        for p in &picks {
            if let Some((name, m)) = settings
                .machines
                .iter()
                .find(|(_, m)| m.chain == p.chain && m.safe == safe)
            {
                if m.module == alloy::primitives::Address::ZERO {
                    placeholder_module.push((p.chain.clone(), name.clone()));
                    continue;
                }
                return Err(McpError::invalid_params(
                    format!(
                        "{checksummed} is already configured on {} as [safes.{name}] with module {} — nothing to add; `verify_setup` / `orbit-mcp discover-module` for its module",
                        p.chain,
                        m.module.to_checksum(None)
                    ),
                    None,
                ));
            }
        }
        if !placeholder_module.is_empty() && placeholder_module.len() != picks.len() {
            return Err(McpError::invalid_params(
                "this call mixes chains where the safe is already configured (module placeholder) with chains where it is not — call once per situation",
                None,
            ));
        }
        if !placeholder_module.is_empty() {
            // SET THE MODULE on the existing block(s): identify per chain, write only the `module =` line, reload.
            let mut reports: Vec<serde_json::Value> = Vec::new();
            let mut wrote = false;
            // No watcher reload between these writes and their refresh.
            let config_write = if apply {
                Some(self.config_write_guard().await)
            } else {
                None
            };
            for p in &picks {
                let name = placeholder_module
                    .iter()
                    .find(|(c, _)| c == &p.chain)
                    .map(|(_, n)| n.clone())
                    .expect("checked above");
                let ident = match p.rpc.parse::<reqwest::Url>() {
                    Ok(url) => {
                        use alloy::providers::{Provider as _, ProviderBuilder};
                        let provider = ProviderBuilder::new()
                            .connect_client(crate::chain::pacing::client(url))
                            .erased();
                        sc::identify_module(&provider, safe, &p.chain, &name, p.module).await
                    }
                    Err(e) => sc::ModuleIdentification {
                        module: None,
                        deploy_block: None,
                        source: sc::ModuleSource::None,
                        on_safe: sc::OnSafe::NotRead,
                        lines: vec![format!("`{}` is not a URL ({e}); no identification", p.rpc)],
                    },
                };
                let mut written: Option<String> = None;
                if apply && let Some(m) = &ident.module {
                    let addr: alloy::primitives::Address = m.parse().map_err(|e| {
                        McpError::internal_error(
                            crate::redact::scrub(&format!("module `{m}`: {e}")),
                            None,
                        )
                    })?;
                    let backup = crate::migrate::update_module_in_config(
                        &settings.config_path(),
                        &name,
                        addr,
                        chrono::Utc::now().timestamp(),
                    )
                    .map_err(|e| {
                        McpError::internal_error(
                            crate::redact::scrub(&format!("config write: {e}")),
                            None,
                        )
                    })?;
                    written = Some(backup.display().to_string());
                    wrote = true;
                }
                reports.push(serde_json::json!({
                    "chain": p.chain,
                    "name": name,
                    "rpc_source": p.rpc_source,
                    "module": ident.module,
                    "module_source": ident.source,
                    "deploy_block": ident.deploy_block,
                    "identification": ident.lines,
                    "module_written": written.is_some(),
                    "backup": written,
                }));
            }
            let refresh = if wrote {
                self.apply_refresh().await
            } else {
                serde_json::json!(null)
            };
            drop(config_write);
            let unidentified: Vec<String> = reports
                .iter()
                .filter(|r| r["module"].is_null())
                .filter_map(|r| r["chain"].as_str().map(str::to_string))
                .collect();
            let next = if !apply {
                "nothing was written (apply_config=false)".to_string()
            } else if unidentified.is_empty() {
                "the module is now set on the existing block(s) — verify_setup(<name>) says what remains".to_string()
            } else {
                format!(
                    "the safe is already configured on {}; its module is still NOT identified (placeholder kept): read `identification` — the module must be ENABLED on the Safe for enumeration to find it (the owner batch does that), or pass `module` to verify a known address",
                    unidentified.join(", ")
                )
            };
            return Ok(CallToolResult::success(vec![Content::text(json_pretty(
                &serde_json::json!({
                    "safe": checksummed,
                    "probes": probes,
                    "chains": reports,
                    "config": { "applied": wrote, "mode": "module set on the existing block", "path": settings.config_path().display().to_string() },
                    "refresh": refresh,
                    "next": next,
                }),
            ))]));
        }
        // Who controls it, and whether Orbit knows that to be the user, before anything is saved.
        use crate::onboard::connected_safe as cs;
        let mut keys: Vec<serde_json::Value> = Vec::new();
        let mut marks: Vec<(u64, Vec<Address>)> = Vec::new();
        for p in &picks {
            let network = crate::kit_chain::display_name(&p.chain);
            let refusal = |words: String, code: &str| {
                McpError::invalid_params(words, Some(serde_json::json!({"code": code})))
            };
            let read = match p.rpc.parse::<reqwest::Url>() {
                Ok(url) => {
                    let provider = alloy::providers::ProviderBuilder::new()
                        .connect_client(crate::chain::pacing::client(url));
                    let provider = alloy::providers::Provider::erased(provider);
                    cs::approval_keys(&provider, &p.chain, safe).await
                }
                Err(e) => Err(e.to_string()),
            };
            let (owners, threshold) = match read {
                Ok(read) => read,
                Err(_) if apply => {
                    return Err(refusal(cs::UNREADABLE.into(), "safe_unreadable"));
                }
                Err(_) => {
                    keys.push(serde_json::json!({"chain": p.chain, "ownership": "not_read"}));
                    continue;
                }
            };
            let chain_id = crate::chain::chain_id_for(&p.chain);
            let ownership = match chain_id {
                Some(id) => cs::judge(&settings, id, safe, &owners),
                None => {
                    return Err(refusal(
                        format!(
                            "Orbit doesn't know the network `{}`, so it can't connect a wallet there. Nothing was saved.",
                            p.chain
                        ),
                        "unknown_network",
                    ));
                }
            };
            if let cs::Ownership::SomeoneElses(known) = &ownership {
                return Err(refusal(
                    format!(
                        "The wallet {checksummed} on {network} isn't controlled by the approval key Orbit knows as the user's ({}), so it wasn't connected and nothing was saved. Its approval keys are {}. Ask the user to check the address. If it is right, the user adds their approval key to that wallet in the Safe app first.",
                        full_addresses(known),
                        full_addresses(&owners)
                    ),
                    "not_the_users_safe",
                ));
            }
            let known = ownership == cs::Ownership::Known;
            if !known && let Some(id) = chain_id {
                marks.push((id, owners.clone()));
            }
            keys.push(serde_json::json!({
                "chain": p.chain,
                "approval_keys": owners.iter().map(|o| o.to_checksum(None)).collect::<Vec<_>>(),
                "approvals_needed": threshold,
                "ownership": if known { "known" } else { "not_confirmed" },
                "tell_the_user": format!(
                    "On {network}, this wallet is controlled by {} ({threshold} needed to approve). Check that {} yours.",
                    full_addresses(&owners),
                    if owners.len() == 1 { "this approval key is" } else { "these approval keys are" }
                ),
            }));
        }
        // `orbit-mcp init`'s zero-address placeholder machine, if the host
        // booted from the starter: the first block replaces it in place.
        // A wallet Orbit can't confirm as the user's takes neither its place, nor the name setup gives
        // its own Safe, nor the default: those stay free for the new wallet setup makes.
        let unconfirmed = !marks.is_empty();
        let placeholder: Option<String> = settings
            .machines
            .iter()
            .find(|(_, m)| m.safe == alloy::primitives::Address::ZERO && !unconfirmed)
            .map(|(n, _)| n.clone());
        let any_default = unconfirmed || settings.machines.values().any(|m| m.default_context);

        // Identify the module per chain (non-interactive core).
        let mut taken: Vec<String> = settings.machines.keys().cloned().collect();
        if let Some(ph) = &placeholder {
            taken.retain(|t| t != ph);
        }
        if unconfirmed {
            taken.extend(
                picks
                    .iter()
                    .map(|p| crate::onboard::corridor::machine_name(&p.chain)),
            );
        }
        let mut blocks: Vec<sc::SafeBlock> = Vec::new();
        let mut chain_reports: Vec<serde_json::Value> = Vec::new();
        // Where this installation's own setup made the Safe or its module: connected without a
        // module too (a state folder brought back while setup was still open).
        let mut own_setup: Vec<String> = Vec::new();
        // Networks nobody named where the Safe doesn't have the module.
        let mut left_out: Vec<(String, McpError)> = Vec::new();
        for p in &picks {
            let name = sc::machine_name_for(&p.chain, &checksummed, &taken);
            taken.push(name.clone());
            let ident = match p.rpc.parse::<reqwest::Url>() {
                Ok(url) => {
                    use alloy::providers::{Provider as _, ProviderBuilder};
                    let provider = ProviderBuilder::new()
                        .connect_client(crate::chain::pacing::client(url))
                        .erased();
                    sc::identify_module(&provider, safe, &p.chain, &name, p.module).await
                }
                Err(e) => sc::ModuleIdentification {
                    module: None,
                    deploy_block: None,
                    source: sc::ModuleSource::None,
                    on_safe: sc::OnSafe::NotRead,
                    lines: vec![format!("`{}` is not a URL ({e}); no identification", p.rpc)],
                },
            };
            let set_up_here =
                crate::onboard::quick_setup::Store::new(settings.state_dir().join("quick-setup"))
                    .set_up_here(&p.chain, safe);
            if set_up_here == Ok(true) {
                own_setup.push(p.chain.clone());
            } else if apply {
                let on_safe = if set_up_here.is_err() && ident.on_safe != sc::OnSafe::Enabled {
                    sc::OnSafe::NotRead
                } else {
                    ident.on_safe
                };
                if let Err(e) = refuse_without_orbits_module(on_safe, &checksummed, &p.chain) {
                    if !every_network || on_safe != sc::OnSafe::NotThere {
                        return Err(e);
                    }
                    left_out.push((p.chain.clone(), e));
                }
            }
            chain_reports.push(serde_json::json!({
                "chain": p.chain,
                "name": name,
                "rpc_source": p.rpc_source,
                "module": ident.module,
                "module_source": ident.source,
                "orbits_module": ident.on_safe,
                "deploy_block": ident.deploy_block,
                "identification": ident.lines.iter().map(|l| if set_up_here == Ok(true) { l.clone() } else { connected_identification(l) }).collect::<Vec<_>>(),
            }));
            if left_out.iter().any(|(chain, _)| *chain == p.chain) {
                continue;
            }
            blocks.push(sc::SafeBlock {
                name,
                chain: p.chain.clone(),
                rpc: p.custom_rpc.clone(),
                module: ident.module,
                deploy_block: ident.deploy_block,
            });
        }

        if blocks.is_empty()
            && let Some((_, e)) = left_out.pop()
        {
            return Err(e);
        }
        marks.retain(|(id, _)| {
            blocks
                .iter()
                .any(|b| crate::chain::chain_id_for(&b.chain) == Some(*id))
        });

        let (config, refresh) = if apply {
            let path = settings.config_path();
            // No watcher reload between this write and its own refresh.
            let config_write = self.config_write_guard().await;
            // The marks first: a Safe is never connected without the one it needs.
            for (chain_id, owners) in &marks {
                cs::mark(&settings.state_dir(), *chain_id, safe, owners).map_err(|_| {
                    McpError::internal_error(
                        "Orbit couldn't save its record of this wallet, so nothing was changed",
                        None,
                    )
                })?;
            }
            // A connection supplied here for a network with no Safe and no guard is the plain route (as
            // record_rpc_profile is there), so it is the approved list. A guarded network keeps its approved list;
            // the load gate reports the difference.
            for b in &blocks {
                if let Some(rpc) = &b.rpc
                    && !crate::connections_approved::is_guarded(&settings, &b.chain)
                {
                    crate::connections_approved::record(&settings, &b.chain, std::slice::from_ref(rpc))
                        .map_err(|_| {
                            McpError::internal_error(
                                "The approved connection record could not be saved; nothing was changed",
                                None,
                            )
                        })?;
                }
            }
            let w = sc::write_safe_blocks(
                &path,
                &checksummed,
                &blocks,
                !any_default,
                placeholder.as_deref(),
                chrono::Utc::now().timestamp(),
            )
            .map_err(|e| {
                McpError::internal_error(crate::redact::scrub(&format!("config write: {e}")), None)
            })?;
            let mut refresh = self.apply_refresh().await;
            drop(config_write);
            // The reload's own row for a Safe with no permissions lists setup steps that can't be
            // completed for a connected Safe in this version.
            for b in blocks.iter().filter(|b| !own_setup.contains(&b.chain)) {
                if let Some(row) = refresh
                    .get_mut("safes")
                    .and_then(|rows| rows.get_mut(&b.name))
                    && row["rootfile"]
                        .as_str()
                        .is_some_and(|r| r.starts_with("none"))
                {
                    row["rootfile"] = serde_json::json!(CONNECTED_NO_PERMISSIONS);
                }
            }
            (serde_json::json!(w), refresh)
        } else {
            (
                serde_json::json!({
                    "applied": false,
                    "would_write": blocks
                        .iter()
                        .filter(|b| connectable(&probes, &keys, &chain_reports, &own_setup, &b.chain))
                        .map(|b| format!("[safes.{}]", b.name))
                        .collect::<Vec<_>>(),
                    "replaces_placeholder": placeholder,
                }),
                serde_json::json!(null),
            )
        };
        let unidentified: Vec<String> = chain_reports
            .iter()
            .filter(|r| r["module"].is_null())
            .filter_map(|r| r["chain"].as_str().map(str::to_string))
            .filter(|chain| own_setup.contains(chain))
            .collect();
        let mut next = if !apply {
            if blocks
                .iter()
                .all(|b| connectable(&probes, &keys, &chain_reports, &own_setup, &b.chain))
            {
                "Nothing was written (apply_config=false). Relay each approval_keys.tell_the_user, then call again with apply_config omitted to connect the wallet.".to_string()
            } else {
                "Nothing was written (apply_config=false), and connecting it now would be refused: read `probes`, `approval_keys` and each network's `orbits_module` (it must be enabled on the wallet) to see why.".to_string()
            }
        } else if unidentified.is_empty() {
            "The wallet is connected and its balances can be read; verify_setup(<name>) says what else works. Relay each approval_keys.tell_the_user.".to_string()
        } else {
            format!(
                "The wallet is connected, but its setup on {} isn't finished, so Orbit can't read or use it there yet. Relay each approval_keys.tell_the_user, then call get_onboarding_status for the next step.",
                unidentified.join(", ")
            )
        };
        if !left_out.is_empty() {
            next = format!(
                "{next} Not connected on {}: the wallet doesn't have Orbit's module there.",
                left_out
                    .iter()
                    .map(|(chain, _)| crate::kit_chain::display_name(chain))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        if apply && !marks.is_empty() {
            next = format!(
                "{next} {}",
                cs::not_confirmed_next(self.wallets_can_be_taken_out())
            );
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "safe": checksummed,
                "probes": probes,
                "approval_keys": keys,
                "chains": chain_reports,
                "config": config,
                "refresh": refresh,
                "next": next,
            }),
        ))]))
    }

    #[tool(
        description = "LOCAL-STATE WRITE. Required surface: wizard or chat. Ask once: browser wizard or chat. Always allow either choice, including in a VM. On a remote host the browser link may need a private connection; if it does not open, switch to chat with saved progress. Do not ask environment or browser-proof questions. Optional browser_access evidence is advisory and never required to serve the owner page. Preserve authentication, signing and spend consent. Then follow `next`. Offer only networks whose quick_setup is true in get_onboarding_status.networks."
    )]
    pub(crate) async fn record_onboarding_surface(
        &self,
        Parameters(args): Parameters<RecordOnboardingSurfaceArgs>,
    ) -> Result<CallToolResult, McpError> {
        // No first-setup step runs before the access code.
        crate::access_code::gate(&self.settings())?;
        let surface = crate::onboard::surface::Surface::parse(&args.surface).ok_or_else(|| {
            McpError::invalid_params(
                format!(
                    "surface `{}` is not one of wizard | chat (aliases: ui, owner_page, conversation)",
                    args.surface
                ),
                None,
            )
        })?;
        let settings = self.settings();
        if let Some(raw) = args.browser_access.as_deref() {
            let access = serde_json::from_value::<crate::onboard::access::BrowserAccess>(
                serde_json::json!(raw),
            )
            .map_err(|_| {
                McpError::invalid_params(
                    "browser_access must be local, user_forward, unavailable, or unknown",
                    None,
                )
            })?;
            crate::onboard::access::record(
                &settings.state_dir(),
                crate::onboard::access::Evidence {
                    owner_browser: access,
                    reason: args.browser_evidence.clone().unwrap_or_default(),
                    secure_file_download: false,
                },
            )
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        }
        let access = crate::onboard::access::decision(&settings.state_dir());
        if let Some(raw_chain) = args.chain.as_deref() {
            let chain = crate::kit_chain::canonicalize(raw_chain);
            crate::kit_chain::network_by_key(&chain).ok_or_else(||
                McpError::invalid_params("Choose a verified network profile. New-Safe deployment and existing-Safe connection have separate capabilities.", None))?;
            crate::kit_chain::new_setup_availability(&chain)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
            refuse_unavailable_initial_chain(&settings, &chain, None)?;
            let existing = crate::onboard::surface::load_chain(&settings.state_dir());
            if setup_started(&settings) && existing.as_deref() != Some(chain.as_str()) {
                return Err(McpError::invalid_params(
                    "Initial setup is already recorded. Resume that chain; add another chain from Manage.",
                    None,
                ));
            }
            crate::onboard::surface::record_chain(&settings.state_dir(), &chain).map_err(|e| {
                McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
            })?;
        }
        crate::onboard::surface::record(&settings.state_dir(), surface)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        let next = match surface {
            crate::onboard::surface::Surface::Wizard => {
                crate::onboard::surface::wizard_next_for(&settings.state_dir())
            }
            crate::onboard::surface::Surface::Chat => {
                match crate::onboard::surface::load_chain(&settings.state_dir()) {
                    // With one network to start on there is nothing to choose: it is recorded here.
                    None => match crate::onboard::surface::only_initial_network() {
                        Some((key, once)) if !setup_started(&settings) => {
                            crate::onboard::surface::record_chain(&settings.state_dir(), &key)
                                .map_err(|e| {
                                    McpError::internal_error(
                                        crate::redact::scrub(&e.to_string()),
                                        None,
                                    )
                                })?;
                            format!("{once} {}", self.chat_setup_next(&settings))
                        }
                        _ => crate::onboard::surface::choose_chain_next(),
                    },
                    Some(chain) if crate::kit_chain::new_safe_support(&chain).is_err() => {
                        crate::onboard::surface::existing_chain_next(&chain)
                    }
                    Some(_) => self.chat_setup_next(&settings).to_owned(),
                }
            }
        };
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "surface": surface.as_str(),
                "onboarding_access": access,
                "chain": crate::onboard::surface::load_chain(&settings.state_dir()),
                "next": next,
            }),
        ))]))
    }

    #[tool(
        description = "LOCAL-STATE WRITE + config write. Record the network connection profile before signers: kind=private (recommended/paid — pass url=https://…) or kind=public (fragile, slow, rate-limited; often no archive). Writes [rpc_urls] (public writes the measured public endpoint list, primary first; private keeps the measured public primary behind it as failover) and hot-reloads providers. During setup, ask this AFTER the keystore and BEFORE record_quick_setup_inputs. To change the connection of a network that already has a configured Safe (even with setup progress saved), pass only chain, kind and url, no safe or source_safe; only the address changes; the answer says when a running watchdog needs restart_watchdog. For a fallback list pass urls=[…] instead of url: an ordered list (your private address first, then public fallbacks), saved exactly in that order (no public fallback is added); every entry must answer as this network. Aliases: paid/alchemy/infura → private; publicnode → public. On a network with a Safe, any change to its connections (adding a fallback, replacing, removing or reordering) answers status needs_owner_signature with signing_link, whose message lists the new connections by place and provider address, never a key: paste it in chat complete and, when the owner pastes a signature back, call again with the same request plus confirm and signature. To the user say \"network connection address\" (from a provider like Alchemy or Infura), never the abbreviation RPC."
    )]
    pub(crate) async fn record_rpc_profile(
        &self,
        Parameters(args): Parameters<RecordRpcProfileArgs>,
    ) -> Result<CallToolResult, McpError> {
        crate::heap_future::on_heap(|| self.record_rpc_profile_by(args, false)).await
    }

    /// The setup page's "Save connection" (owner token, same origin). It may also save on a network
    /// whose Safe left these settings, as after the wallet was taken out: there no one's signature
    /// could be asked for. The network stays guarded, so the agent's route stays closed.
    #[cfg(feature = "write")]
    pub(crate) async fn record_rpc_profile_from_owner_page(
        &self,
        args: RecordRpcProfileArgs,
    ) -> Result<CallToolResult, McpError> {
        self.record_rpc_profile_by(args, true).await
    }

    async fn record_rpc_profile_by(
        &self,
        args: RecordRpcProfileArgs,
        from_owner_page: bool,
    ) -> Result<CallToolResult, McpError> {
        // No first-setup step runs before the access code.
        crate::access_code::gate(&self.settings())?;
        let kind = crate::onboard::rpc_choice::RpcKind::parse(&args.kind).ok_or_else(|| {
            McpError::invalid_params(
                format!(
                    "kind `{}` is not one of private | public (aliases: paid, alchemy, infura, publicnode)",
                    args.kind
                ),
                None,
            )
        })?;
        // An ordered list (`urls`) is saved exactly as given; each entry must answer as this network, as a
        // single url must. Checked first: bad input never costs a probe.
        let listed = if args.urls.is_empty() {
            None
        } else {
            crate::onboard::rpc_list::supplied(args.url.as_deref(), &args.urls).map_err(|e| {
                let message = crate::redact::scrub(&e.message);
                if e.address_form {
                    connection_address_invalid(message)
                } else {
                    McpError::invalid_params(message, None)
                }
            })?
        };
        let settings = self.settings();
        let chain = args.chain.as_deref().map(crate::kit_chain::canonicalize)
            .or_else(|| crate::onboard::surface::load_chain(&settings.state_dir()))
            .ok_or_else(|| McpError::invalid_params(
                "Choose the target network first and pass chain=mainnet (Ethereum mainnet, ID 1) or chain=base (Base mainnet, ID 8453).", None))?;
        let network = crate::kit_chain::network_by_key(&chain).ok_or_else(|| {
            McpError::invalid_params(
                format!("chain `{chain}` has no verified network profile"),
                None,
            )
        })?;
        if !crate::onboard::setup_scope::any_set_up(&settings)
            && crate::onboard::surface::load_chain(&settings.state_dir())
                .is_some_and(|selected| selected != chain)
        {
            return Err(McpError::invalid_params(
                "RPC network differs from the selected initial network. Change the initial network choice before recording its RPC.",
                None,
            ));
        }
        refuse_unavailable_initial_chain(&settings, &chain, args.setup_scope.as_ref())?;
        // A network that had a Safe stays guarded even when the Safe is no longer in the settings (removing it
        // from the file must not turn this into the plain, unsigned route). With no Safe to name who signs,
        // only the owner page can change it.
        let guarded_without_safe =
            crate::connections_approved::guarded_without_safe(&settings, &chain);
        if guarded_without_safe && !from_owner_page {
            return Err(McpError::invalid_params(
                format!(
                    "{}'s connections can't be changed from chat right now: its Safe is no \
                     longer in Orbit's settings. Ask the owner to change connections on the \
                     owner page (Settings, Networks).",
                    crate::kit_chain::display_name(&chain)
                ),
                Some(serde_json::json!({"code": "connection_owner_page_only"})),
            ));
        }
        // A network that is already set up changes its connection without setup scope; there is no setup identity to guard.
        let set_up_chain = set_up_chain_rpc_change(&settings, &chain, args.setup_scope.as_ref());
        // Scope precedes even the endpoint probe: a stale add-chain request must not save a new RPC and
        // only then fail in record_inputs.
        let identity = if set_up_chain {
            None
        } else {
            Some(
                crate::onboard::setup_scope::validate_detailed(
                    &settings,
                    &chain,
                    args.setup_scope.as_ref(),
                )
                .map_err(crate::onboard::setup_scope::ScopeError::into_mcp)?,
            )
        };
        let context_before = rpc_setup_context(&settings, &chain, args.setup_scope.as_ref())?;
        // A public connection never silently replaces the owner's own. On add-a-network (a setup context) the
        // own connection is kept and the answer still carries the current setup_context; elsewhere it is a
        // plain refusal. Nothing is written.
        if kind == crate::onboard::rpc_choice::RpcKind::Public
            && args.replace_private != Some(true)
            && let Some(refusal) = keep_private_connection(&settings, &chain)
        {
            let Some(context) = context_before else {
                return Err(refusal);
            };
            let network = crate::kit_chain::display_name(&chain);
            return Ok(CallToolResult::success(vec![Content::text(json_pretty(
                &serde_json::json!({
                    "kind": "private",
                    "chain": chain,
                    "kept_private": true,
                    "owner_words": format!(
                        "Orbit keeps your own network connection for {network}. Nothing was changed."
                    ),
                    "setup_context": context,
                    "next": "The owner's own connection for this network is kept. Continue adding \
                             the network with this setup_context (its revision is current).",
                }),
            ))]));
        }
        let config_before = std::fs::read(settings.config_path()).map_err(|_| {
            McpError::invalid_params("Setup config could not be read; nothing was saved", None)
        })?;
        let disk =
            Settings::load_allowing_no_safes_from(&settings.config_path()).map_err(|_| {
                McpError::invalid_params("Setup config is invalid; nothing was saved", None)
            })?;
        if serde_json::to_value(&disk.machines).ok()
            != serde_json::to_value(&settings.machines).ok()
        {
            return Err(McpError::invalid_params(
                "Safe configuration on disk changed; refresh before recording RPC",
                None,
            ));
        }
        // An endpoint handed to Orbit is known to the scrub before any probe or save can print it.
        for url in args.url.iter().chain(args.urls.iter()) {
            crate::redact::register_endpoint(
                url,
                Some(&format!(
                    "your {} endpoint",
                    crate::kit_chain::display_name(&chain)
                )),
            );
        }
        // The public default is an ordered list (primary first); a private endpoint keeps the public primary behind it.
        let public_list: Vec<String> = crate::onboard::rpc_choice::public_rpcs_for(&chain)
            .into_iter()
            .map(str::to_string)
            .collect();
        let public = public_list.first().cloned();
        let (primary, fallback, probe) = match (kind, listed.as_deref()) {
            (crate::onboard::rpc_choice::RpcKind::Private, Some([first, rest @ ..])) => {
                (first.clone(), rest.to_vec(), None)
            }
            (crate::onboard::rpc_choice::RpcKind::Public, Some([first, rest @ ..])) => {
                let probed = crate::onboard::rpc_choice::probe_block_number(first).await;
                (first.clone(), rest.to_vec(), Some(probed))
            }
            (crate::onboard::rpc_choice::RpcKind::Private, _) => {
                let url = args
                    .url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        connection_address_invalid(
                            "private RPC needs url=https://… (Alchemy, Infura, or any HTTPS endpoint)",
                        )
                    })?;
                if crate::onboard::rpc_choice::is_plain_http_to_another_machine(url) {
                    return Err(connection_address_invalid(format!(
                        "The supplied RPC URL {}",
                        crate::onboard::rpc_choice::PLAIN_HTTP_REFUSED
                    )));
                }
                if !crate::onboard::rpc_choice::is_https_rpc_url(url) {
                    return Err(connection_address_invalid(
                        "The supplied RPC URL is not an http(s) endpoint",
                    ));
                }
                let fallback: Vec<String> = public
                    .filter(|p| p != url && !crate::onboard::rpc_choice::is_loopback_rpc(url))
                    .into_iter()
                    .collect();
                (url.to_string(), fallback, None)
            }
            (crate::onboard::rpc_choice::RpcKind::Public, _) => {
                let supplied = args
                    .url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                // Only the measured default carries its own fallbacks (all of them, in order); a URL the caller names
                // is written alone.
                let fallback: Vec<String> = if supplied.is_none() {
                    public_list.iter().skip(1).cloned().collect()
                } else {
                    Vec::new()
                };
                let url = supplied
                    .or_else(|| public.clone())
                    .ok_or_else(|| {
                        McpError::invalid_params(
                            format!(
                                "no measured public RPC for `{chain}` — pass url=https://… or use kind=private"
                            ),
                            None,
                        )
                    })?;
                if crate::onboard::rpc_choice::is_plain_http_to_another_machine(&url) {
                    return Err(connection_address_invalid(format!(
                        "The supplied RPC URL {}",
                        crate::onboard::rpc_choice::PLAIN_HTTP_REFUSED
                    )));
                }
                if !crate::onboard::rpc_choice::is_https_rpc_url(&url) {
                    return Err(connection_address_invalid(crate::redact::url(&format!(
                        "url `{url}` is not an http(s) RPC endpoint"
                    ))));
                }
                let probed = crate::onboard::rpc_choice::probe_block_number(&url).await;
                (url, fallback, Some(probed))
            }
        };
        let mut urls = vec![primary.clone()];
        urls.extend(fallback.iter().cloned());
        // The primary must answer as the right network. A backup from Orbit's own measured list that cannot be
        // reached right now is still saved (reads hedge across the list and skip a backup that does not answer),
        // with a plain note; one that answers as ANOTHER network still refuses.
        let mut unreachable_backups = 0usize;
        let mut answered: Vec<String> = Vec::new();
        for (i, url) in urls.iter().enumerate() {
            if let Err(e) = crate::onboard::rpc_choice::verify_chain(url, network.chain_id).await {
                // A list you named is checked entry by entry, like one url.
                if i > 0
                    && listed.is_none()
                    && crate::onboard::rpc_choice::is_unreachable_identity_error(&e)
                {
                    tracing::warn!(error = %crate::redact::url(&e), "record_rpc_profile: a backup connection did not answer; saved anyway");
                    unreachable_backups += 1;
                    continue;
                }
                return Err(connection_probe_failed(&chain, &e));
            }
            answered.push(url.clone());
        }
        // A network with a configured Safe adopts a new connection only after Orbit's reference connections
        // agree with it. (A skipped backup above is from Orbit's own measured list.) Paced with the owner's own
        // `[fork]` knobs.
        crate::onboard::reference_rpc::check_adoption_tuned(
            &answered,
            &chain,
            &crate::onboard::reference_rpc::safes_on_chain(&settings, &chain),
            crate::onboard::reference_reads::Tuning::from_fork(&settings.fork),
        )
        .await
        .map_err(adoption_refused)?;
        // With no Safe the check above has nothing to compare, so the network's history is compared instead.
        if guarded_without_safe {
            crate::onboard::reference_rpc::check_history(
                &answered,
                &chain,
                crate::onboard::reference_reads::Tuning::from_fork(&settings.fork),
            )
            .await
            .map_err(adoption_refused)?;
        }
        // What the send gate reads is this network's ordered [rpc_urls] list; the reference endpoints it is
        // checked against are compiled in and cannot change here. On a network with a configured Safe, ANY change
        // to that list, an appended fallback included, needs the signature of a wallet that controls every Safe on
        // that network, bound to the before and after digests and showing the new list readably. A network without
        // a Safe stays plain.
        // On HyperEVM, each entry is asked the order path's own pinned read before anything is saved or signed, so a
        // connection that serves HyperCore reads only at `latest` is named up front. A measurement like the block
        // probe: it never refuses by itself.
        let pinned_reads = crate::reads::pinned_call::check_connections(
            &chain,
            &answered,
            crate::onboard::reference_rpc::safes_on_chain(&settings, &chain)
                .first()
                .map(|s| s.safe),
        )
        .await;
        #[cfg(feature = "write")]
        if let Some(asked) = self
            .rpc_change_owner_gate(&settings, &chain, &urls, &args)
            .await?
        {
            return Ok(match &pinned_reads {
                Some(check) => with_field(asked, "pinned_reads", check.clone()),
                None => asked,
            });
        }
        // Probe awaits do not reserve an old context: revalidate under the same serialization as setup inputs
        // and package selection, and keep it held through persistence, reload and the returned context.
        let _setup_guard = crate::onboard::setup_scope::MUTATION.lock().await;
        #[cfg(feature = "write")]
        let pipeline = self.pipeline_snapshot();
        #[cfg(feature = "write")]
        let _send_guard = pipeline.send_lock.lock().await;
        let current = self.settings();
        let current_identity = if set_up_chain {
            None
        } else {
            Some(
                crate::onboard::setup_scope::validate_detailed(
                    &current,
                    &chain,
                    args.setup_scope.as_ref(),
                )
                .map_err(crate::onboard::setup_scope::ScopeError::into_mcp)?,
            )
        };
        if set_up_chain_rpc_change(&current, &chain, args.setup_scope.as_ref()) != set_up_chain
            || current_identity != identity
            || current.config_path() != settings.config_path()
            || current.state_dir() != settings.state_dir()
            || serde_json::to_value(&current).ok() != serde_json::to_value(&settings).ok()
            || std::fs::read(settings.config_path()).ok().as_ref() != Some(&config_before)
            || rpc_setup_context(&current, &chain, args.setup_scope.as_ref())? != context_before
            || (!current.machines.values().any(|m| !m.safe.is_zero())
                && crate::onboard::surface::load_chain(&current.state_dir())
                    .is_some_and(|selected| selected != chain))
        {
            return Err(McpError::invalid_params(
                "Setup scope or configuration changed during RPC verification; nothing was saved",
                None,
            ));
        }
        // After MUTATION and send_lock (the lock order), held through this write's own refresh.
        let config_write = self.config_write_guard().await;
        let now = chrono::Utc::now().timestamp();
        // This route passed its owner gate (the owner's signature on a network with a Safe; plain without one),
        // so the new list is the approved one. Recorded BEFORE the file changes, so no other Orbit's watcher can
        // see the new file without its approval.
        let previous_approved = crate::connections_approved::record(&settings, &chain, &urls)
            .map_err(|_| {
                McpError::internal_error(
                    "The approved connection record could not be saved; nothing was changed",
                    None,
                )
            })?;
        let backup = match crate::migrate::set_rpc_url_in_config(
            &settings.config_path(),
            &chain,
            &urls,
            now,
        ) {
            Ok(b) => b,
            Err(e) => {
                crate::connections_approved::restore(&settings, &chain, previous_approved);
                return Err(McpError::invalid_params(
                    crate::redact::scrub(&e.to_string()),
                    None,
                ));
            }
        };
        let profile = crate::onboard::rpc_choice::RpcProfile {
            kind,
            chain: chain.clone(),
            url: primary.clone(),
            // The record keeps its one-fallback shape; the config holds the whole ordered list.
            fallback: fallback.first().cloned(),
            recorded_unix: now,
        };
        // The file is the first sitting's profile; a configured network's change must not overwrite another chain's record.
        if crate::onboard::rpc_choice::should_record(&settings.state_dir(), set_up_chain, &chain) {
            crate::onboard::rpc_choice::record(&settings.state_dir(), &profile).map_err(|e| {
                McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
            })?;
        }
        let config_written = std::fs::read(settings.config_path())
            .map_err(|_| McpError::internal_error("RPC saved but config readback failed", None))?;
        let refresh = self.apply_refresh().await;
        drop(config_write);
        if !matches!(refresh["config"].as_str(), Some("reloaded" | "unchanged"))
            || (refresh["signer"]["reloaded"] == false && refresh["signer"]["tried_again"] != true)
        {
            return Err(McpError::invalid_params(
                "RPC configuration was saved but the running Orbit could not reload it; reconnect the wallet or repair configuration before continuing",
                None,
            ));
        }
        let refreshed = self.settings();
        let setup_context = rpc_setup_context(&refreshed, &chain, args.setup_scope.as_ref())?;
        if refreshed.state_dir() != settings.state_dir()
            || refreshed.config_path() != settings.config_path()
            || serde_json::to_value(&refreshed.machines).ok()
                != serde_json::to_value(&settings.machines).ok()
            || std::fs::read(settings.config_path()).ok().as_ref() != Some(&config_written)
            || !rpc_context_transition_matches(context_before.as_ref(), setup_context.as_ref())
            || refreshed.rpc_urls.get(&chain).map(|v| v.list()) != Some(urls.clone())
        {
            return Err(McpError::invalid_params(
                "RPC was saved but setup changed or reload is incomplete; refresh context before continuing",
                None,
            ));
        }
        if let (Some(scope), Some(identity)) = (&args.setup_scope, &identity) {
            let mut scope = scope.clone();
            if let Some(context) = &setup_context {
                scope.context_revision = context["revision"].as_str().map(str::to_owned);
            }
            if &crate::onboard::setup_scope::validate_detailed(&refreshed, &chain, Some(&scope))
                .map_err(crate::onboard::setup_scope::ScopeError::into_mcp)?
                != identity
            {
                return Err(McpError::invalid_params(
                    "RPC saved but setup identity changed; refresh before continuing",
                    None,
                ));
            }
        }
        // A set-up network gets no setup step back, only whether a running watchdog still uses the previous connection.
        let watchdog_restart_required =
            set_up_chain.then(|| watchdog_uses_previous_rpc(&refreshed, &chain));
        let next = if let Some(restart) = watchdog_restart_required {
            set_up_chain_rpc_next(
                &chain,
                crate::onboard::setup_scope::setup_progress_saved(&refreshed, &chain),
                restart,
            )
        } else {
            let target_has_safe = settings.machines.values().any(|m| {
                crate::kit_chain::canonicalize(&m.chain) == chain
                    && crate::onboard::setup_scope::counts_as_set_up(&settings, m)
            });
            let source = if target_has_safe {
                Ok(None)
            } else {
                crate::onboard::add_chain_context::source_name(
                    &settings,
                    &chain,
                    args.setup_scope
                        .as_ref()
                        .and_then(|scope| scope.source_safe.as_deref()),
                )
                .and_then(|name| {
                    name.map(|name| crate::onboard::add_chain_context::source(&settings, &name))
                        .transpose()
                })
            };
            // The owner's answers for this network are in already: a changed connection asks nothing again.
            let answered = matches!(source, Ok(None))
                && crate::onboard::quick_setup::Store::new(
                    settings.state_dir().join("quick-setup"),
                )
                .get(
                    &chain,
                    crate::onboard::quick_setup::QuickSetupState::CollectInputs,
                )
                .ok()
                .flatten()
                .is_some_and(|r| r.inputs.is_some());
            let next = if crate::kit_chain::new_safe_support(&chain).is_err() {
                crate::onboard::surface::existing_chain_next(&chain)
            } else if answered {
                CONNECTION_CHANGED_NEXT.to_string()
            } else if let Ok(Some(src)) = &source {
                // The source Safe's current owners, read on chain; the saved copy for review only when that fails.
                match crate::onboard::copied_owners::read(&settings.state_dir(), src).await {
                    Ok(copied) => crate::onboard::linear::add_chain_copied_inputs_next(
                        &src.chain,
                        &chain,
                        &copied.owners,
                        copied.threshold as u32,
                    ),
                    Err(_) => {
                        let signers = src
                            .owners
                            .iter()
                            .map(|a| a.parse::<Address>().expect("typed source owner"))
                            .collect::<Vec<_>>();
                        crate::onboard::linear::add_chain_confirm_inputs_next(
                            &src.chain,
                            &chain,
                            &signers,
                            src.threshold.unwrap_or(0) as u32,
                        )
                    }
                }
            } else if let Err(error) = source {
                format!(
                    "RPC saved. {error}. Read get_add_chain_context with an explicit source Safe before reviewing the destination owner wallets."
                )
            } else {
                crate::onboard::linear::collect_inputs_next().to_string()
            };
            if !answered
                && crate::kit_chain::new_safe_support(&chain).is_ok()
                && crate::onboard::setup_plan::default_for_chain(&chain).is_none()
            {
                format!("{next} {}", crate::kit_chain::explicit_setup_next(&chain))
            } else {
                next
            }
        };
        let mut body = serde_json::json!({
            "kind": kind.as_str(),
            "chain": chain,
            "url": primary,
            "fallback": fallback.first(),
            "fallbacks": fallback,
            "config_backup": backup.display().to_string(),
            "refresh": refresh,
            "setup_context": setup_context,
            "next": next,
        });
        if let Some(restart) = watchdog_restart_required {
            body["watchdog_restart_required"] = serde_json::json!(restart);
        }
        // From a one-shot call, say how a running Orbit gets it.
        if let Some(note) = self.running_orbit_note() {
            body["running_orbit"] = serde_json::json!(note);
        }
        if let Some(check) = pinned_reads {
            body["pinned_reads"] = check;
        }
        if unreachable_backups > 0 {
            body["backup_note"] = serde_json::json!(
                "A backup connection didn't answer just now. It is saved anyway, and Orbit uses it \
                 whenever it answers. Nothing else is needed."
            );
        }
        if kind == crate::onboard::rpc_choice::RpcKind::Public {
            body["remaining_risk"] =
                serde_json::json!(crate::onboard::rpc_choice::public_remaining_risk());
            match probe {
                Some(Ok(block)) => body["probe"] = serde_json::json!({ "eth_blockNumber": block }),
                Some(Err(why)) => body["probe"] = serde_json::json!({ "error": why }),
                None => {}
            }
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &body,
        ))]))
    }

    #[tool(
        description = "LOCAL-STATE WRITE. Record Option 1 Quick Setup's inputs for a chain — the signers that will own the Safe and the threshold — as the `collect_inputs` receipt — the INPUTS OF RECORD for that chain: the runner (`orbit-mcp quick-setup` / the console's start button) checks its own --signers/--threshold against this receipt and REFUSES on a mismatch rather than overriding either (only you know which intent is current; the refusal names both sets and the remedy). Signers: FULL 0x + 40-hex CHECKSUM case, no duplicates; threshold 1..=count. Nothing runs and nothing touches a chain: this is the answer to the one question nobody can derive. Re-recording replaces the previous answer for that chain (the receipt file is overwritten by its own identity). Read networks.setup_requirements: HyperEVM requires explicit setup_plan package_ids. proposal_transport is optional: omitted, it is safe_service (the owner's Safe app queue) wherever the chain's Safe Transaction Service is verified, else owner_export; owner_export stays available as the explicit fallback. Pass the care level as preset and the rough amount as balance_anchor from the one first-setup reply: the care level sets the wait (cautious 600 s, balanced 120 s, active 30 s) unless module_cooldown_seconds is given, and adding a network copies the source Safe's wait; module_wait.source says which. Package signatures, chain compatibility, credential entitlement, live factory availability and owner approval remain separate checks."
    )]
    pub(crate) async fn record_quick_setup_inputs(
        &self,
        Parameters(args): Parameters<RecordQuickSetupInputsArgs>,
    ) -> Result<CallToolResult, McpError> {
        // No first-setup step runs before the access code.
        crate::access_code::gate(&self.settings())?;
        use crate::onboard::quick_setup::{QuickSetupInputs, QuickSetupState, Receipt, Store};
        let _setup_guard = crate::onboard::setup_scope::MUTATION.lock().await;
        #[cfg(feature = "write")]
        let pipeline = self.pipeline_snapshot();
        #[cfg(feature = "write")]
        let _send_guard = pipeline.send_lock.lock().await;
        crate::kit_chain::new_safe_support(&args.chain)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let settings = self.settings();
        refuse_unavailable_initial_chain(&settings, &args.chain, args.setup_scope.as_ref())?;
        let style = match args.style.as_deref() {
            None => None,
            Some(raw) => Some(crate::onboard::layers::Style::parse(raw).ok_or_else(|| {
                McpError::invalid_params("style must be saving, investing or trading", None)
            })?),
        };
        if !settings.rpc_urls.contains_key(&args.chain) {
            let mut known: Vec<&String> = settings.rpc_urls.keys().collect();
            known.sort();
            return Err(McpError::invalid_params(
                format!(
                    "chain `{}` is not configured under [rpc_urls] (configured: {})",
                    args.chain,
                    known
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                None,
            ));
        }
        // Whether "the defaults" recorded below are the full list. False only when a first setup took
        // the defaults while the catalog couldn't be read.
        let mut defaults_known = true;
        let selected_plan = match &args.setup_plan {
            Some(input) => {
                // An omitted route is the chain's default.
                let plan = input.for_chain(&args.chain);
                plan.validate(&args.chain)
                    .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
                plan
            }
            // With nothing recorded, an add-network takes the source Safe's packages the new network offers (as the
            // page copies them); a first setup keeps the chain's default.
            None => match crate::onboard::setup_plan::load(&settings.state_dir(), &args.chain)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?
            {
                Some(plan) => Some(plan),
                None => {
                    let source = self.add_network_source_packages(
                        &settings,
                        &args.chain,
                        args.setup_scope.as_ref(),
                    );
                    if source.is_empty() {
                        // A first setup's defaults are the page's.
                        self.first_setup_default_plan_known(&settings, &args.chain)
                            .await
                            .map(|(plan, known)| {
                                defaults_known = known;
                                plan
                            })
                    } else {
                        crate::onboard::setup_plan::add_network_default(&args.chain, &source)
                    }
                }
            }
            .ok_or_else(|| {
                McpError::invalid_params(crate::kit_chain::explicit_setup_next(&args.chain), None)
            })?,
        };
        let chain_id = crate::kit_chain::network_by_key(&args.chain)
            .unwrap()
            .chain_id;
        crate::chain::module_factory::refuse_unmeasured_factory(chain_id)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        if args.signers.is_empty() {
            return Err(McpError::invalid_params(
                "at least one signer is required — the addresses that will own the Safe",
                None,
            ));
        }
        let mut signers: Vec<alloy::primitives::Address> = Vec::with_capacity(args.signers.len());
        for (i, s) in args.signers.iter().enumerate() {
            let a = crate::owner_targets::parse_checksummed(&format!("signers[{i}]"), s).map_err(
                |e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None),
            )?;
            if signers.contains(&a) {
                return Err(McpError::invalid_params(
                    format!("signer {} is listed twice", a.to_checksum(None)),
                    None,
                ));
            }
            signers.push(a);
        }
        if args.threshold == 0 || args.threshold as usize > signers.len() {
            return Err(McpError::invalid_params(
                format!(
                    "threshold must be 1..={} (the number of signers), got {}",
                    signers.len(),
                    args.threshold
                ),
                None,
            ));
        }
        if let Some(t) = &args.tier
            && !["free", "basic", "pro"].contains(&t.as_str())
        {
            return Err(McpError::invalid_params(
                format!("tier `{t}` is not one of free | basic | pro"),
                None,
            ));
        }
        // Validated against the PRESET_SPELLINGS set (the enum's own serde names plus the accepted alias),
        // normalized so a receipt never carries two spellings of one column.
        let preset = match &args.preset {
            None => None,
            Some(p) => Some(
                crate::onboard::quick_setup::normalize_preset(p).ok_or_else(|| {
                    McpError::invalid_params(
                        format!("preset `{p}` is not one of cautious | balanced | active"),
                        None,
                    )
                })?,
            ),
        };
        if let Some(b) = &args.balance_anchor {
            let parsed =
                crate::portfolio::Signed::parse_units(b, crate::portfolio::exposure::GLOBAL_SCALE)
                    .map_err(|e| {
                        McpError::invalid_params(
                            crate::redact::scrub(&format!(
                                "balance_anchor {b:?} is unparseable: {e}"
                            )),
                            None,
                        )
                    })?;
            if parsed.is_zero() {
                return Err(McpError::invalid_params(
                    "balance_anchor must be greater than zero — every money cap is sized from it"
                        .to_string(),
                    None,
                ));
            }
        }
        // A Safe already handed to its wallets keeps them here.
        if let Some(refusal) = crate::onboard::owner_pin::inputs_change_refusal(
            &settings.state_dir(),
            &args.chain,
            &signers,
            args.threshold,
        ) {
            return Err(McpError::invalid_params(refusal, None));
        }
        // A creation that was sent and isn't settled yet keeps the wallets it was made from, also when the network
        // shows nothing of it. The same answers go on without a read.
        #[cfg(feature = "write")]
        {
            use crate::onboard::creation_sent as sent;
            let refuse = |code: &str, words: &str, first: Option<&sent::Sent>| {
                let first = first
                    .map(|s| serde_json::json!({"signers": s.keys(), "threshold": s.threshold}));
                Err(McpError::invalid_params(
                    words.to_owned(),
                    Some(
                        serde_json::json!({"code": code, "owner_words": words, "first_choice": first}),
                    ),
                ))
            };
            let provider = self.providers();
            // A wallet that has arrived is left to the check on its address below, and to the next run.
            match sent::others(
                &settings.state_dir(),
                &args.chain,
                chain_id,
                provider.get(&args.chain).ok(),
                None,
                |s| s.has_answers(&signers, args.threshold),
            )
            .await
            {
                Ok(sent::Others::None | sent::Others::Arrived { .. }) => {}
                Ok(sent::Others::MayArrive(first)) => {
                    let words = sent::still_open(&first, &signers);
                    return refuse(sent::STILL_OPEN_CODE, &words, Some(&first));
                }
                Err(_) => return refuse(sent::UNCHECKED_CODE, sent::UNCHECKED, None),
            }
        }
        // The Safe's address follows from the recorded wallets and threshold, and money may already have been sent
        // to it. Once a contract or any money is there, the set it was derived from can't change (the money would
        // be left at an address no new Safe would have). Unreadable refuses too.
        if let Some(operator) = self.signer_operator()
            && let Ok(Some(recorded)) = crate::onboard::quick_setup::recorded_seed(
                &crate::onboard::quick_setup::Store::new(settings.state_dir().join("quick-setup")),
                &args.chain,
                operator,
            )
            && (recorded.owners != signers || recorded.threshold != args.threshold)
        {
            let locked = match self.providers().get(&args.chain) {
                Ok(p) => match crate::onboard::quick_setup::proxy_creation_code(p).await {
                    Ok(code) => match recorded.predict_pinned(&code) {
                        Ok(safe) => match crate::chain::chain_id_for(&args.chain) {
                            Some(chain_id) => crate::onboard::predicted_safe::money_may_be_there(
                                p, chain_id, safe,
                            )
                            .await
                            .map_err(|_| crate::onboard::predicted_safe::WALLETS_UNCHECKED),
                            None => Err(crate::onboard::predicted_safe::WALLETS_UNCHECKED),
                        },
                        Err(_) => Err(crate::onboard::predicted_safe::WALLETS_UNCHECKED),
                    },
                    Err(_) => Err(crate::onboard::predicted_safe::WALLETS_UNCHECKED),
                },
                Err(_) => Err(crate::onboard::predicted_safe::WALLETS_UNCHECKED),
            };
            match locked {
                Ok(false) => {}
                Ok(true) => {
                    return Err(McpError::invalid_params(
                        crate::onboard::predicted_safe::WALLETS_LOCKED_BY_FUNDS,
                        Some(serde_json::json!({"code": "wallets_locked_by_funds"})),
                    ));
                }
                Err(why) => {
                    return Err(McpError::invalid_params(
                        why,
                        Some(serde_json::json!({"code": "wallets_unchecked"})),
                    ));
                }
            }
        }
        // The owner's module-wait choice, when the user gave one; otherwise a new network copies the source Safe's
        // wait (read on chain), else the care level sets it; with none of these the owner is asked. An explicit wait
        // is validated here; every wait is recorded only after the scope checks below pass.
        if let Some(seconds) = args.module_cooldown_seconds {
            crate::setup::cooldowns::validate(seconds).map_err(|e| {
                McpError::invalid_params(
                    crate::redact::scrub(&e),
                    Some(crate::setup::cooldowns::choice_needed_data(&args.chain)),
                )
            })?;
        }
        let store = Store::new(settings.state_dir().join("quick-setup"));
        let inputs = QuickSetupInputs {
            signers: signers.clone(),
            threshold: args.threshold,
            tier: args.tier.clone(),
            preset,
            balance_anchor: args.balance_anchor.clone(),
            // EXPLICIT ONLY: the caller's Option, carried verbatim; no derivation happens at record time.
            allow_debt: args.allow_debt,
        };
        let setup_identity = crate::onboard::setup_scope::validate_detailed(
            &self.settings(),
            &args.chain,
            args.setup_scope.as_ref(),
        )
        .map_err(crate::onboard::setup_scope::ScopeError::into_mcp)?;
        crate::onboard::setup_scope::bind(&settings, &setup_identity)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        // A different plan replaces the recorded one until the Safe is deployed or a batch was generated, sent or signed.
        crate::onboard::setup_plan::record_before_deploy(
            &settings.state_dir(),
            &args.chain,
            &selected_plan,
            plan_replace_facts(&settings, &args.chain),
        )
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        if args.setup_plan.is_some() {
            crate::onboard::setup_plan::mark_selection_recorded(&settings.state_dir(), &args.chain)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        }
        // An explicit wait wins. The copied or care-level wait is recorded only when no wait is recorded, or (care
        // level) the recorded one also came from a care level.
        let wait_source = match args.module_cooldown_seconds {
            Some(_) => {
                super::cooldown_tools::record_choice(
                    &settings.state_dir(),
                    &args.chain,
                    args.module_cooldown_seconds,
                )?;
                None
            }
            None => {
                use crate::setup::cooldowns::{care_level_may_set, save_unless_chosen};
                let care_ok = care_level_may_set(&settings.state_dir(), chain_id);
                let copied = match self
                    .add_network_source_wait(&settings, &args.chain, args.setup_scope.as_ref())
                    .await
                {
                    Some((seconds, from)) => Some((seconds, Some(from), "source_safe")),
                    None if care_ok => inputs
                        .preset
                        .as_deref()
                        .and_then(crate::setup::cooldowns::wait_for_care_level_name)
                        .map(|seconds| (seconds, None, "care_level")),
                    None => None,
                };
                match copied {
                    // The person may have chosen on the page during the read above: that stays.
                    Some((seconds, from, label)) => {
                        save_unless_chosen(&settings.state_dir(), chain_id, seconds, from)
                            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e), None))?
                            .then_some(label)
                    }
                    None => None,
                }
            }
        };
        store
            .put(&Receipt {
                state: QuickSetupState::CollectInputs,
                chain: args.chain.clone(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: Some(inputs.clone()),
            })
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        // Gather answers never asked, said out loud: a caller that recorded only part sees which answers remain open,
        // so re-asking is a read of this list, never an inference from nulls. `allow_debt` is deliberately NOT here:
        // silence is a legitimate final state (the preset column or a package requirement answers it at proposal time).
        let mut never_asked: Vec<&str> = Vec::new();
        if inputs.tier.is_none() {
            never_asked.push("tier");
        }
        if inputs.preset.is_none() {
            never_asked.push("preset");
        }
        if inputs.balance_anchor.is_none() {
            never_asked.push("balance_anchor");
        }
        // What was stored, read back, and the one question left before setup can run, when the wait between actions isn't chosen.
        let module_wait =
            crate::setup::cooldowns::chosen_seconds(&settings.state_dir(), &args.chain);
        let safe_exists_on_chain =
            !crate::onboard::context::configured_on_chain(&settings.machines, &args.chain)
                .is_empty()
                || matches!(
                    store.get(&args.chain, QuickSetupState::SafeDeployed),
                    Ok(Some(r)) if r.actual.is_some()
                );
        let mut answer = serde_json::json!({
            "chain": args.chain,
            "recorded": {
                "signers": signers.iter().map(|a| a.to_checksum(None)).collect::<Vec<_>>(),
                "threshold": args.threshold,
                "tier": inputs.tier,
                "preset": inputs.preset,
                "balance_anchor": inputs.balance_anchor,
                "allow_debt": inputs.allow_debt,
                "setup_plan": selected_plan,
                "proposal_transport": selected_plan.proposal_transport,
                "module_cooldown_seconds": module_wait,
            },
            "never_asked": never_asked,
            // The defaults were taken before the catalog could be read: the list above is not the
            // full set yet, so the agent names the packages when the setup run returns them.
            "default_packages_note": (!defaults_known).then_some(DEFAULT_PACKAGES_NOT_KNOWN_YET),
            "store": settings.state_dir().join("quick-setup").display().to_string(),
            // This tool is route-blind (it validates [rpc_urls] and never reads [safes.*]), so it can record quick-setup
            // inputs for a chain that already has a Safe; it says what exists, with the same sentence the CLI uses, from
            // one constant. `deploys_a_new_safe` keys on "this chain already has a Safe", so add-a-chain needs its own line.
            "adding_a_chain": crate::onboard::context::adding_a_chain_line(
                &args.chain,
                &crate::onboard::context::set_up_elsewhere(&settings, &args.chain),
            ),
            "deploys_a_new_safe": crate::onboard::context::deploys_a_new_safe_line(
                &args.chain,
                &crate::onboard::context::configured_on_chain(&settings.machines, &args.chain),
            ),
            "next": if crate::onboard::context::set_up_elsewhere(&settings, &args.chain)
                .is_empty()
            {
                crate::onboarding_quick_setup::inputs_recorded_next()
            } else {
                crate::onboarding_quick_setup::INPUTS_RECORDED_ADD_NETWORK_NEXT
            },
            // The shell form only once the Safe exists; before it, the run that creates the Safe waits for the owner's start.
            "command_alternative": safe_exists_on_chain.then(|| format!(
                "{} — runs (or resumes) Option 1 on this chain with these inputs; get_onboarding_status(chain) shows the picture",
                crate::onboarding_quick_setup::run_instruction(&args.chain, Some(&inputs)),
            )),
        });
        if module_wait.is_none() {
            answer["module_wait"] = serde_json::json!({
                "chosen_seconds": null,
                "question": crate::setup::cooldowns::QUESTION,
                "options_seconds": crate::setup::cooldowns::OPTIONS_SECONDS,
            });
            answer["next"] = serde_json::json!(inputs_recorded_wait_next());
        } else if let (Some(source), Some(seconds)) = (wait_source, module_wait) {
            // The wait was set for the owner from what they chose (the care level, or the Safe the network is added from).
            // It is shown here and in the batch's settings review they sign.
            answer["module_wait"] = serde_json::json!({
                "chosen_seconds": seconds,
                "source": source,
                "words": crate::setup::cooldowns::sentence(seconds),
            });
        }
        // On add-network, say whether the recorded wallets are the source Safe's current ones; a different set is never silent.
        if let Some((matches, copied, source_chain)) = self
            .add_network_owner_match(
                &settings,
                &args.chain,
                args.setup_scope.as_ref(),
                &signers,
                args.threshold,
            )
            .await
        {
            answer["owners_match_source"] = serde_json::json!(matches);
            match (matches, copied) {
                (Some(false), Some(copied)) => {
                    answer["source_owners"] = serde_json::json!({
                        "chain": source_chain,
                        "signers": copied.owners.iter().map(|a| a.to_checksum(None)).collect::<Vec<_>>(),
                        "threshold": copied.threshold,
                    });
                    answer["next"] = serde_json::json!(format!(
                        "The wallets or approval threshold recorded for `{}` differ from the ones your `{source_chain}` Safe has now (source_owners). Show the owner both lists side by side and ask which to use; record their answer with record_quick_setup_inputs before run_quick_setup. {}",
                        args.chain,
                        answer["next"].as_str().unwrap_or_default()
                    ));
                }
                (None, _) => {
                    answer["next"] = serde_json::json!(format!(
                        "Orbit could not read the wallets your `{source_chain}` Safe has now, so it cannot say these match. Show the owner the recorded wallets and threshold and ask them to confirm before run_quick_setup. {}",
                        answer["next"].as_str().unwrap_or_default()
                    ));
                }
                _ => {}
            }
        }
        // The add-network revision after the answers were recorded.
        crate::onboard::setup_scope::add_context_revision(
            &mut answer,
            &settings,
            &args.chain,
            args.setup_scope.as_ref(),
        );
        // The style is kept apart from the receipt (it can change later).
        if let Some(style) = style {
            crate::onboard::layers::record_style(&settings.state_dir(), style)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
            answer["style"] = serde_json::json!(style.words());
            if let Some(note) =
                crate::onboard::layers::layer_note(inputs.tier.as_deref().unwrap_or("free"), style)
            {
                answer["style_note"] = serde_json::json!(note);
            }
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &answer,
        ))]))
    }

    #[tool(
        description = "LOCAL-STATE QUOTE STAGING (no payment); reads the curator's billing picture (passively when no tier is given) so `paid_plan.status` is the plan state get_billing_status reports, and an old quote shows as `paid_plan.quote_status`. Paid upgrades only when requested. Return signed catalog terms plus a durable 24-hour maximum exact Base payer quote (terms re-checked at payment); identical refresh preserves the review (and its confirmation). Without a tier it stages nothing and reports any current held_review. No subscription approval or collection is authorized until explicit confirm_subscription with this payment reference. Select a configured Base Safe; never infer a Base payer from a Safe on another chain."
    )]
    pub(crate) async fn present_subscription_quote(
        &self,
        Parameters(args): Parameters<PresentSubscriptionQuoteArgs>,
    ) -> Result<CallToolResult, McpError> {
        use crate::onboard::subscription_consent as consent;
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let tier = args.tier.as_deref().unwrap_or("");
        if !tier.is_empty() && !matches!(tier, "basic" | "pro") {
            return Err(McpError::invalid_params("tier must be basic or pro", None));
        }
        let settings = self.settings();
        // An earlier payment record whose payment the curator already showed settled, left waiting by a later read,
        // is settled from the curator's current record first (the reconciling read get_billing_status makes), before
        // the collection lock below, under which that read can't write. Shown settled or ended, it no longer holds a
        // new plan back; still uncertain, it is refused below with its typed code.
        if !tier.is_empty()
            && let Ok(payer) = self.subscription_payer(&machine)
            && crate::onboard::paid_progress::any_settles_on_read(
                &settings.state_dir(),
                payer.safe_address,
            )
        {
            let _ = self
                .billing_status(
                    BillingStatusArgs {
                        machine: Some(machine.clone()),
                        refresh_index: Some(true),
                    },
                    false,
                )
                .await;
        }
        // A quote asked beside a status read (the owner page sends both) waits briefly for a collection, review or
        // reconciliation in progress rather than failing; after a few seconds the refusal is typed, so the page retries.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let _guard = loop {
            match consent::lock(&settings.state_dir()) {
                Ok(guard) => break guard,
                Err(busy) if std::time::Instant::now() >= deadline => return Err(busy.into()),
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            }
        };
        // Never offer a new quote while a collected payment waits for the issuer's index: that is the moment a second
        // payment happens.
        if !tier.is_empty()
            && consent::activating_payment(
                &settings.state_dir(),
                &self.subscription_payer(&machine)?,
                chrono::Utc::now().timestamp(),
            )
            .is_some()
        {
            return Ok(CallToolResult::success(vec![Content::text(json_pretty(
                &serde_json::json!({
                    "safe": machine,
                    "quote": null,
                    "activating": true,
                    "next": crate::onboard::paid_progress::ACTIVATING,
                }),
            ))]));
        }
        let mut packages = Vec::new();
        let mut unavailable_tiers = Vec::new();
        let mut review = None;
        let mut held_review = None;
        // The billing answer the plan's state is read from.
        let mut billing_seen: Option<serde_json::Value> = None;
        let mut quoted_curator: Option<String> = None;
        for selected in if tier.is_empty() {
            vec!["basic", "pro"]
        } else {
            vec![tier]
        } {
            let q = match self.current_subscription_quote(&machine, selected).await {
                Ok(q) => q,
                Err(error) if !tier.is_empty() => return Err(error),
                Err(_) => {
                    unavailable_tiers.push(serde_json::json!({"tier":selected,"reason":"Current signed terms could not be verified. Retry the quote."}));
                    continue;
                }
            };
            let terms = &q.terms;
            quoted_curator.get_or_insert_with(|| q.curator.clone());
            packages.push(serde_json::json!({
                "package_id":terms.package_id,"tier":terms.tier_id,"price_raw":terms.amount_raw,
                "price_human":terms.amount_human,"token":terms.token,"token_symbol":terms.token_symbol,
                "period_s":terms.period_s,"frequency":format!("every {}s",terms.period_s),
                "spender":terms.spender,"source":terms.source,"curator":q.curator,"endpoint":q.endpoint,
            }));
            if tier.is_empty() {
                // A display quote never stages; it reports the review already held for this payer while its terms are current,
                // so a page adopts it instead of staging another plan over it.
                if let Ok(Some(held)) = consent::load(&settings.state_dir(), &q.payer)
                    && held.quote.terms.tier_id == selected
                    && held.quote.validate(chrono::Utc::now().timestamp()).is_ok()
                    && held.quote.matches_current(&q)
                {
                    // The page adopts the review from exactly these fields (subscriptionPayment.ts `held_review`).
                    held_review = Some(serde_json::json!({
                        "tier":selected,"quote":&held.quote,"payment":held.quote.reference(),
                        "confirmed":held.confirmed_at.is_some(),
                    }));
                }
            } else {
                // A quote is staged only against a confirmed billing picture for this curator. If its read just refused the key
                // or did not answer (a curator outage), the Safe could already hold the plan, and staging here would pay twice.
                // Reuses get_billing_status's own per-curator read (with check_funds off); no new threshold is added.
                let billing_check = self
                    .billing_status(
                        BillingStatusArgs {
                            machine: Some(machine.clone()),
                            refresh_index: Some(true),
                        },
                        false,
                    )
                    .await?;
                // Unreadable billing output must not be treated as "fine" and let a quote through: fail closed, same as an
                // unconfirmed read.
                let billing_body: Option<serde_json::Value> = billing_check
                    .content
                    .first()
                    .and_then(|c| c.as_text())
                    .and_then(|t| serde_json::from_str(&t.text).ok());
                if crate::onboard::paid_progress::billing_unconfirmed_or_unreadable(
                    billing_body.as_ref(),
                    &q.curator,
                ) {
                    let (msg, data) =
                        crate::onboard::paid_progress::billing_unconfirmed_refusal(selected);
                    return Err(McpError::invalid_params(msg, Some(data)));
                }
                billing_seen = billing_body;
                // Supersession shares the collection lock with dispatch and checkout retirement.
                if let Some(old) = consent::load(&settings.state_dir(), &q.payer)
                    .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?
                    && (old.quote.validate(chrono::Utc::now().timestamp()).is_err()
                        || !old.quote.matches_current(&q))
                {
                    #[cfg(feature = "write")]
                    let scope = crate::owner::checkout_drafts::Scope {
                        safe: q.payer.safe.clone(),
                        expected_safe: q.payer.safe_address,
                        expected_chain_id: q.payer.chain_id,
                        module: q.payer.module_address,
                    };
                    #[cfg(feature = "write")]
                    self.subscription_rereview_guard_locked(
                        &scope,
                        &old.quote.reference(),
                        &_guard,
                    )
                    .await?;
                    #[cfg(not(feature = "write"))]
                    refuse_uninspectable_approval_history(&settings.state_dir())?;
                }
                review = Some(
                    consent::stage_locked(&settings.state_dir(), q, chrono::Utc::now().timestamp())
                        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?,
                );
            }
        }
        let payer = self.subscription_payer(&machine)?;
        // `paid_plan.status` is the plan's state as billing reads it (a passive read when no quote was staged), never the quote's.
        if billing_seen.is_none() {
            billing_seen = self
                .billing_status(
                    BillingStatusArgs {
                        machine: Some(machine.clone()),
                        refresh_index: Some(false),
                    },
                    false,
                )
                .await
                .ok()
                .and_then(|r| {
                    r.content
                        .first()
                        .and_then(|c| c.as_text())
                        .and_then(|t| serde_json::from_str(&t.text).ok())
                });
        }
        let paid_plan = crate::onboard::billing_record::quote_paid_plan(
            consent::picture(
                &settings.state_dir(),
                &payer,
                chrono::Utc::now().timestamp(),
            ),
            crate::onboard::billing_record::plan_for_quote(
                billing_seen.as_ref(),
                quoted_curator.as_deref(),
            ),
        );
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "safe":machine,"safe_source":machine_source,"safe_address":payer.safe_address,
                "payment_network":{"chain":"base","chain_id":8453},"packages":packages,"unavailable_tiers":unavailable_tiers,
                "quote":review.as_ref().map(|r| &r.quote),
                "payment":review.as_ref().map(|r| r.quote.reference()),
                "confirmed":review.as_ref().is_some_and(|r| r.confirmed_at.is_some()),
                "held_review":held_review,
                "consent_gate":true,
                "paid_plan":paid_plan,
                "next":if tier.is_empty() {"Choose basic or pro and present_subscription_quote again before confirmation."} else {crate::onboard::subscribe::confirm_next()},
            }),
        ))]))
    }

    #[tool(
        description = "LOCAL-STATE CONSENT, no transaction. Only after the human reviews and explicitly confirms the exact Base payer, amount, token, spender, tier and period. Supply the payment reference from present_subscription_quote. Revalidates fresh signed terms and scope; stale/expired quotes refuse. Does not approve USDC or collect. Repeated confirmation of the same quote is idempotent."
    )]
    pub(crate) async fn confirm_subscription(
        &self,
        Parameters(args): Parameters<ConfirmSubscriptionArgs>,
    ) -> Result<CallToolResult, McpError> {
        use crate::onboard::subscription_consent as consent;
        let settings = self.settings();
        let _guard = consent::lock(&settings.state_dir())?;
        let fresh = self
            .current_subscription_quote(&args.payment.payer.safe, &args.tier)
            .await?;
        let stored = consent::load(&settings.state_dir(), &args.payment.payer)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        if stored.as_ref().is_some_and(|r| r.confirmed_at.is_none()) {
            #[cfg(feature = "write")]
            let p = &args.payment.payer;
            #[cfg(feature = "write")]
            let scope = crate::owner::checkout_drafts::Scope {
                safe: p.safe.clone(),
                expected_safe: p.safe_address,
                expected_chain_id: p.chain_id,
                module: p.module_address,
            };
            #[cfg(feature = "write")]
            self.subscription_rereview_guard_locked(&scope, &args.payment, &_guard)
                .await?;
            #[cfg(not(feature = "write"))]
            refuse_uninspectable_approval_history(&settings.state_dir())?;
        }
        let review = consent::confirm_locked(
            &settings.state_dir(),
            &args.payment,
            &fresh,
            chrono::Utc::now().timestamp(),
        )
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "confirmed":true,"tier":review.quote.terms.tier_id,"payment":review.quote.reference(),
                "confirmed_at":review.confirmed_at,"expires_at":review.quote.expires_at,
                "next":crate::onboard::subscribe::collect_next(&review.quote.terms.tier_id),
            }),
        ))]))
    }

    #[tool(
        description = "LOCAL-STATE WRITE. Record a named working-kit receipt after the owner batch executes. REQUIRED `step`: aha_deposit | aha_swap | guardian_funded | watchdog_prepared. Advances the free first-sitting rail. Do not skip to paid upgrade."
    )]
    pub(crate) async fn record_working_kit_step(
        &self,
        Parameters(args): Parameters<RecordWorkingKitStepArgs>,
    ) -> Result<CallToolResult, McpError> {
        let step = crate::onboard::working_kit::KitStep::parse(&args.step).ok_or_else(|| {
            McpError::invalid_params(
                format!(
                    "step `{}` is not one of aha_deposit | aha_swap | guardian_funded | watchdog_prepared",
                    args.step
                ),
                None,
            )
        })?;
        if matches!(
            step,
            crate::onboard::working_kit::KitStep::GuardianFunded
                | crate::onboard::working_kit::KitStep::WatchdogPrepared
        ) {
            return Err(McpError::invalid_params(
                "Guardian funding and watchdog health require live verification. Use fund_guardian / prepare_watchdog; a manual receipt cannot establish either condition.",
                None,
            ));
        }
        let settings = self.settings();
        crate::onboard::working_kit::record(&settings.state_dir(), step)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "step": step.as_str(),
                "next": crate::onboard::working_kit::next_from_receipts(&settings.state_dir()),
            }),
        ))]))
    }

    #[tool(
        description = "LOCAL RUNTIME WRITE. Verify guardian native gas, reuse or extend a compatible existing watchdog without restarting it, or configure and start the matching separate user process, then verify a healthy cycle bound to chain, Safe, module, guardian and process identity. Reuses a matching healthy process and refuses duplicates or unsupported hosts. No routine confirmation needed. Startup alone never means completion."
    )]
    pub(crate) async fn prepare_watchdog(
        &self,
        Parameters(args): Parameters<PrepareWatchdogArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.prepare_watchdog_as(args, StartAs::ByName).await
    }

    pub(crate) async fn prepare_watchdog_as(
        &self,
        args: PrepareWatchdogArgs,
        start: StartAs,
    ) -> Result<CallToolResult, McpError> {
        #[cfg(all(test, feature = "write"))]
        super::restart_tools::StartsForTest::note(&self.state_dir(), &start);
        #[cfg(all(test, feature = "write"))]
        if super::protection_tools::watchdog_start_hangs_for_test(&self.state_dir()) {
            std::future::pending::<()>().await;
        }
        #[cfg(not(feature = "write"))]
        {
            let _ = (args, start);
            Err(McpError::invalid_params(
                "Starting or changing the watchdog requires the write-enabled Orbit",
                None,
            ))
        }
        #[cfg(feature = "write")]
        {
            let settings = self.settings();
            let (name, _) = self.resolve_machine(args.machine)?;
            let cfg = self.machine_cfg(&name)?;
            if args
                .expected_safe
                .is_some_and(|expected| expected != cfg.safe)
                || args.expected_chain_id.is_some_and(|expected| {
                    Some(expected) != crate::chain::chain_id_for(&cfg.chain)
                })
            {
                return Err(McpError::invalid_params(
                    "Selected watchdog Safe or chain changed; refresh before preparing",
                    None,
                ));
            }
            let guardian = crate::settings::guardian_address_for(&cfg, &settings.state_dir())
                .map(|g| g.address)
                .filter(|g| !g.is_zero())
                .ok_or_else(|| {
                    McpError::invalid_params(
                        "Configure the guardian identity before starting its watchdog.",
                        None,
                    )
                })?;
            let scope = crate::watchdog_runtime::Scope {
                chain_id: crate::chain::chain_id_for(&cfg.chain)
                    .ok_or_else(|| McpError::invalid_params("Unknown watchdog chain", None))?,
                safe: cfg.safe,
                module: cfg.module,
                guardian,
            };
            let revalidate_scope = || -> Result<(), McpError> {
                let current = self.settings();
                let unchanged = current.state_dir() == settings.state_dir()
                    && current.machines.get(&name).is_some_and(|m| {
                        m.chain == cfg.chain
                            && m.safe == cfg.safe
                            && m.module == cfg.module
                            && crate::settings::guardian_address_for(m, &current.state_dir())
                                .is_some_and(|g| g.address == guardian)
                    });
                if unchanged {
                    Ok(())
                } else {
                    Err(McpError::invalid_params(
                        "Watchdog Safe, chain, module, guardian or state directory changed; refresh before continuing",
                        None,
                    ))
                }
            };
            let health = self.gas_health(&name, None).await;
            revalidate_scope()?;
            if health["guardian"]["sufficient"] != true {
                // A guardian that needs gas is a state with a next step (the protection plan's top-up, with amounts),
                // not an unverifiable error. A health read that couldn't tell stays the refusal it was.
                if health["guardian"]["sufficient"] == false {
                    let plan = self
                        .protection_plan(crate::watchdog_settings::Identity {
                            safe: name.clone(),
                            expected_safe: cfg.safe,
                            expected_chain_id: scope.chain_id,
                        })
                        .await
                        .ok();
                    return Ok(CallToolResult::success(vec![Content::text(json_pretty(
                        &guardian_needs_gas_answer(
                            &cfg.chain,
                            plan,
                            &health,
                            // Still watching: a live watchdog whose cycle covers this Safe.
                            crate::watchdog_runtime::load(&settings.state_dir()).is_some_and(|c| {
                                c.watching(&crate::watchdog_runtime::Scope {
                                    chain_id: scope.chain_id,
                                    safe: cfg.safe,
                                    module: cfg.module,
                                    guardian,
                                })
                            }),
                        ),
                    ))]));
                }
                return Err(McpError::invalid_params(
                    "Guardian native funding is not verified. Run fund_guardian, then resume watchdog setup.",
                    Some(health),
                ));
            }
            let state = settings.state_dir();
            // One that would end at logout is moved to this session first; the gate then finds the
            // moved one, or none and starts it.
            #[cfg(unix)]
            if let Some(moving) = crate::watchdog_autostart::move_to_this_session(&state) {
                for _ in 0..150 {
                    if moving.exited().is_some() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
            }
            // The start gate: everything that decides whether a new watchdog may start runs in
            // `watchdog_start_gate`, which the tests drive.
            let (_startup, runtime) = match watchdog_start_gate(
                &state,
                &scope,
                &name,
                &cfg,
                guardian,
                &settings.rpc_urls,
                &revalidate_scope,
                !matches!(start, StartAs::ByName),
            )
            .await?
            {
                StartGate::Answer(answer) => return Ok(answer),
                StartGate::Start { startup, runtime } => (startup, runtime),
            };
            // Under both locks, which are held up to the start.
            if let StartAs::Restart(review) = &start {
                crate::watchdog_restart::save_reviewed(
                    &self.settings(),
                    review,
                    &_startup,
                    &runtime,
                )
                .map_err(|e| {
                    McpError::invalid_params(
                        crate::redact::scrub(&e),
                        Some(serde_json::json!({"code": REVIEW_CHANGED})),
                    )
                })?;
            }
            // The separate daemon is stopped. Read current Orbit settings only now;
            // live extension above never replaces its existing RPC snapshots.
            revalidate_scope()?;
            let restart_settings = self.settings();
            let guardian_path = crate::settings::guardian_keystore_path(&state);
            // The total-loss limit comes only from the signed mandate, and only when every governed Safe counts in one currency.
            let window_loss = crate::setup::containment::window_loss_checked(
                &restart_settings,
                &self.providers(),
                &[name.as_str()],
            )
            .await;
            let config_body = crate::onboard::working_kit::render_watchdog_toml_with_loss(
                &restart_settings.rpc_urls,
                &[(name.clone(), cfg.chain.clone(), cfg.module, cfg.safe)],
                &guardian_path,
                window_loss.amount(),
            );
            let config = format!(
                "state_dir = {}\n\n{}",
                serde_json::to_string(&state.to_string_lossy()).unwrap_or_default(),
                config_body
            );
            let path = crate::watchdog_runtime::directory(&state).join("watchdog.toml");
            let saved = match std::fs::symlink_metadata(&path) {
                Ok(_) => Some(
                    crate::watchdog_config::read(&path)
                        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?,
                ),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(_) => {
                    return Err(McpError::invalid_params(
                        "Saved watchdog configuration is unavailable",
                        None,
                    ));
                }
            };
            let config = crate::watchdog_config::startup_config(
                saved.as_deref(),
                config.as_bytes(),
                &name,
                &cfg,
                &restart_settings.machines,
                &restart_settings.rpc_urls,
            )
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
            let binary = crate::watchdog_autostart::binary_beside_orbit()
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
            revalidate_scope()?;
            {
                let current = self.inner.settings.read().unwrap();
                crate::watchdog_config::validate_startup_settings(&config, &current, guardian)
                    .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
                crate::watchdog_config::save_startup(&path, saved.as_deref(), &config)
                    .map_err(|e| McpError::internal_error(crate::redact::scrub(&e), None))?;
            }
            let log = crate::watchdog_autostart::log_path(&state);
            #[cfg(unix)]
            let spawned =
                crate::watchdog_autostart::start(&state, &path, &config, &binary, runtime)
                    .map_err(|e| McpError::internal_error(crate::redact::scrub(&e), None))?;
            #[cfg(not(unix))]
            let spawned: crate::watchdog_runtime::Spawned = {
                let _ = (binary, runtime);
                return Err(McpError::invalid_params(
                    "This host cannot start a supported user watchdog process.",
                    None,
                ));
            };
            let pid = spawned.pid;
            let expected_digest = crate::watchdog_runtime::digest(&config);
            match first_report(&spawned, FIRST_REPORT_POLLS, || {
                recorded_start(&state, pid, &expected_digest)
                    .filter(|cycle| cycle.matches(&scope, chrono::Utc::now().timestamp()))
            })
            .await
            {
                FirstReport::Reported(cycle) => {
                    revalidate_scope()?;
                    super::protection_tools::clear_failed_start(
                        &self.pipeline(),
                        &crate::watchdog_settings::Identity {
                            safe: name.clone(),
                            expected_safe: cfg.safe,
                            expected_chain_id: scope.chain_id,
                        },
                    );
                    crate::watchdog_autostart::clear_turned_off(&state)
                        .map_err(|e| McpError::internal_error(crate::redact::scrub(&e), None))?;
                    crate::watchdog_autostart::keep_login_item(&state);
                    let after_restart = crate::watchdog_autostart::after_restart(&state);
                    return Ok(CallToolResult::success(vec![Content::text(json_pretty(
                        &serde_json::json!({"status":"healthy","scope":scope,"cycle":cycle,"config":path,"runtime":"user_process","restart_on_host_reboot":after_restart.by_itself(),"after_restart":after_restart,"next":"get_onboarding_status for available capabilities"}),
                    ))]));
                }
                // It stopped before its first report: a failed start now, not a wait that can't end.
                FirstReport::Exited(status) => {
                    return Err(McpError::internal_error(
                        crate::redact::scrub(&format!(
                            "The watchdog stopped right after it started ({status}). Read the watchdog log at {}, fix the cause, then call prepare_watchdog again.",
                            log.display()
                        )),
                        None,
                    ));
                }
                FirstReport::NotYet => {}
            }
            Ok(CallToolResult::success(vec![Content::text(json_pretty(
                &serde_json::json!({"status":"starting_or_blocked","pid":pid,"config":path,"log":log,"runtime":"user_process","restart_on_host_reboot":false,"still_turned_off":crate::watchdog_autostart::turned_off(&state).is_some(),"completion_confirmed":false,"next":"Read get_onboarding_status and the watchdog log. A spawned process is not a verified healthy cycle; do not claim completion or launch another copy."}),
            ))]))
        }
    }
}

/// Why protection is started. Only asked for by name does it start while a person has it turned off:
/// that is how it is turned on again.
#[derive(Debug, Clone)]
pub(crate) enum StartAs {
    ByName,
    /// A part of another step (a top-up, a setup run).
    #[cfg(feature = "write")]
    Along,
    /// The end of a restart: exactly the reviewed settings.
    #[cfg(feature = "write")]
    Restart(Box<crate::watchdog_restart::RestartArgs>),
}
/// The code of a start refused because the reviewed settings don't fit any more.
#[cfg(feature = "write")]
pub(crate) const REVIEW_CHANGED: &str = "restart_review_changed";

/// `prepare_watchdog`'s answer while the guardian needs gas: `status: needs_gas`, plain owner words, and the
/// protection plan whose top-up the owner approves (its `plain` figures carry the amounts). The watchdog is
/// not started; nothing is sent.
#[cfg(feature = "write")]
pub(crate) fn guardian_needs_gas_answer(
    chain: &str,
    plan: Option<serde_json::Value>,
    health: &serde_json::Value,
    watching: bool,
) -> serde_json::Value {
    let network = crate::kit_chain::display_name(chain);
    // C7P (c): what the owner's setup already approved is never asked again. Nothing moves until
    // enable is called (by the agent, following next, or from the owner's page), so the words say so.
    let preapproved = plan
        .as_ref()
        .filter(|p| p["already_approved_by"].is_string());
    if let Some(p) = preapproved {
        let status = needs_gas_status_sentence(watching);
        let amount = p["plain"]["amount"].as_str().unwrap_or("the top-up");
        return serde_json::json!({
            "status": "needs_gas",
            "owner_words": format!("Your protection wallet on {network} needs network fees. {status} Your setup already approved this top-up of {amount} from your wallet, so your agent or your Orbit page can send it without asking you again."),
            "protection_plan": plan,
            "gas_health": health,
            "next": NEEDS_GAS_PREAPPROVED_NEXT,
        });
    }
    let owner_words = match plan.as_ref().and_then(|p| p["plain"]["amount"].as_str()) {
        Some(amount) => format!(
            "Your protection wallet on {network} needs network fees to keep protecting your wallet: {amount}. Approve the top-up to turn protection back on."
        ),
        None => format!(
            "Your protection wallet on {network} needs network fees to keep protecting your wallet. Check the top-up to turn protection back on."
        ),
    };
    serde_json::json!({
        "status": "needs_gas",
        "owner_words": owner_words,
        "protection_plan": plan,
        "gas_health": health,
        "next": "Show the owner protection_plan (its plain figures) and, once they approve, call enable_guardian_protection with its revision; then prepare_watchdog again. Nothing was started or sent.",
    })
}

/// The true state of protection while its wallet is short: a watchdog still running for this Safe
/// watches, but can't pay for an emergency pause; otherwise protection is off.
#[cfg(feature = "write")]
pub(crate) fn needs_gas_status_sentence(watching: bool) -> &'static str {
    if watching {
        "Protection is still on, but its wallet can't pay for an emergency pause."
    } else {
        "Protection is off."
    }
}

/// `prepare_watchdog`'s step when the owner's setup already covers the guardian's top-up.
#[cfg(feature = "write")]
pub(crate) const NEEDS_GAS_PREAPPROVED_NEXT: &str = "The owner's setup already covers this top-up (see protection_plan.already_approved_by): call enable_guardian_protection with protection_plan's revision now, without asking; then call prepare_watchdog again. Nothing was started or sent.";

/// How many half-second polls `prepare_watchdog` waits for a new watchdog's first report.
#[cfg(feature = "write")]
const FIRST_REPORT_POLLS: u32 = 20;

/// What a newly started watchdog did while `prepare_watchdog` waited for it.
#[cfg(feature = "write")]
#[derive(Debug)]
enum FirstReport<T> {
    /// It reported a cycle for this start.
    Reported(T),
    /// It stopped before reporting.
    Exited(std::process::ExitStatus),
    /// Still running, no report yet.
    NotYet,
}

/// What the watchdog started as `pid` with these settings has recorded. Its first record, healthy or
/// not, is what turns protection back on after it was turned off here: the first healthy check can
/// come after `prepare_watchdog` stopped waiting.
#[cfg(feature = "write")]
fn recorded_start(
    state: &std::path::Path,
    pid: u32,
    digest: &str,
) -> Option<crate::watchdog_runtime::Cycle> {
    let cycle = crate::watchdog_runtime::load(state)
        .filter(|cycle| cycle.pid == pid && cycle.config_digest == digest && cycle.live())?;
    if let Err(e) = crate::watchdog_autostart::clear_turned_off(state) {
        // The answer to a healthy report repeats it, and the marker keeps saying so until then.
        tracing::warn!(error = %crate::redact::scrub(&e), "turned-off marker not cleared");
    }
    Some(cycle)
}

/// Polls every half second, up to `polls` times, for the started watchdog's first report
/// (`reported`). A watchdog that has already stopped ends the wait at once.
#[cfg(feature = "write")]
async fn first_report<T>(
    spawned: &crate::watchdog_runtime::Spawned,
    polls: u32,
    reported: impl Fn() -> Option<T>,
) -> FirstReport<T> {
    for _ in 0..polls {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        if let Some(cycle) = reported() {
            return FirstReport::Reported(cycle);
        }
        if let Some(status) = spawned.exited() {
            return FirstReport::Exited(status);
        }
    }
    FirstReport::NotYet
}

#[cfg(all(test, feature = "write", unix))]
mod first_report_tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn log(dir: &tempfile::TempDir) -> std::fs::File {
        std::fs::File::create(dir.path().join("watchdog.log")).unwrap()
    }

    /// A watchdog that starts and exits at once is a failed start within one poll, not ten seconds
    /// of waiting (and then minutes of "not reported yet" on the page).
    #[tokio::test]
    async fn a_watchdog_that_exits_at_once_fails_the_start_straight_away() {
        let dir = tempfile::tempdir().unwrap();
        let mut stub = std::process::Command::new("/bin/sh");
        stub.arg("-c").arg("exit 3");
        let spawned =
            crate::watchdog_runtime::spawn_in_own_session(stub, vec![], log(&dir)).unwrap();
        let started = Instant::now();
        let outcome = first_report(&spawned, FIRST_REPORT_POLLS, || None::<()>).await;
        assert!(
            matches!(outcome, FirstReport::Exited(status) if status.code() == Some(3)),
            "{outcome:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    /// A watchdog that is still running is still waited for, and its report ends the wait.
    #[tokio::test]
    async fn a_running_watchdog_is_waited_for_and_its_report_ends_the_wait() {
        let dir = tempfile::tempdir().unwrap();
        let mut stub = std::process::Command::new("/bin/sh");
        stub.arg("-c").arg("sleep 30");
        let spawned =
            crate::watchdog_runtime::spawn_in_own_session(stub, vec![], log(&dir)).unwrap();
        let waiting = first_report(&spawned, 2, || None::<()>).await;
        let reported = first_report(&spawned, 2, || Some(())).await;
        // SAFETY: stops only the stub this test started.
        unsafe { libc::kill(spawned.pid as libc::pid_t, libc::SIGKILL) };
        assert!(matches!(waiting, FirstReport::NotYet), "{waiting:?}");
        assert!(
            matches!(reported, FirstReport::Reported(())),
            "{reported:?}"
        );
    }
}

/// What the start gate decided.
#[cfg(feature = "write")]
enum StartGate {
    /// A live watchdog already answers for this Safe: this is the reply.
    Answer(CallToolResult),
    /// None is running: start one, holding both locks until it reports.
    Start {
        startup: crate::watchdog_runtime::StartupLock,
        runtime: crate::watchdog_runtime::RuntimeLock,
    },
}

/// Everything that decides whether `prepare_watchdog` may start a new watchdog (and the paths that start
/// none): the startup lock, a live identity-verified cycle (healthy, extended, or still verifying), the host
/// check, then the runtime lock. A running watchdog holds the runtime lock for its whole life, so a free
/// lock means none is: a recent heartbeat or a cycle.json left by a gone process never blocks the start.
#[cfg(feature = "write")]
async fn watchdog_start_gate(
    state: &std::path::Path,
    scope: &crate::watchdog_runtime::Scope,
    name: &str,
    cfg: &crate::settings::MachineConfig,
    guardian: alloy::primitives::Address,
    rpc_urls: &std::collections::BTreeMap<String, crate::settings::Endpoints>,
    revalidate_scope: &(dyn Fn() -> Result<(), McpError> + Sync),
    along: bool,
) -> Result<StartGate, McpError> {
    let startup = crate::watchdog_runtime::StartupLock::acquire(state)
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
    // Turning off takes the same lock, so from here on it can't happen before this start is done.
    if along && let Some(off) = crate::watchdog_autostart::turned_off_words(state) {
        return Err(McpError::invalid_params(off, None));
    }
    if let Some(cycle) = crate::watchdog_runtime::load(state) {
        // It runs and the user wants it on, whatever it is asked to cover below.
        if cycle.live() {
            crate::watchdog_autostart::clear_turned_off(state)
                .map_err(|e| McpError::internal_error(crate::redact::scrub(&e), None))?;
        }
        let saved_digest = crate::watchdog_config::read(
            &crate::watchdog_runtime::directory(state).join("watchdog.toml"),
        )
        .ok()
        .map(|bytes| crate::watchdog_runtime::digest(&bytes));
        if saved_digest.as_deref() == Some(&cycle.config_digest)
            && cycle.matches(scope, chrono::Utc::now().timestamp())
        {
            revalidate_scope()?;
            return Ok(StartGate::Answer(CallToolResult::success(vec![
                Content::text(json_pretty(
                    &serde_json::json!({"status":"healthy","already_running":true,"version_note":cycle.older_version_note(),"scope":scope,"cycle":cycle,"next":"get_onboarding_status for available capabilities"}),
                )),
            ])));
        }
        if cycle.live() {
            if !cycle.scopes.contains(scope)
                || saved_digest.as_deref() != Some(&cycle.config_digest)
            {
                revalidate_scope()?;
                let digest =
                    crate::watchdog_config::extend(state, name, cfg, guardian, rpc_urls, &cycle)
                        .map_err(|reason| McpError::invalid_params(reason, None))?;
                for _ in 0..60 {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    if let Some(updated) = crate::watchdog_runtime::load(state)
                        && updated.pid == cycle.pid
                        && updated.process_start == cycle.process_start
                        && updated.config_digest == digest
                        && updated.matches(scope, chrono::Utc::now().timestamp())
                    {
                        revalidate_scope()?;
                        return Ok(StartGate::Answer(CallToolResult::success(vec![
                            Content::text(json_pretty(
                                &serde_json::json!({"status":"healthy","already_running":true,"version_note":cycle.older_version_note(),"scope_extended":true,"scope":scope,"cycle":updated,"next":"get_onboarding_status for available capabilities"}),
                            )),
                        ])));
                    }
                }
                return Ok(StartGate::Answer(CallToolResult::success(vec![
                    Content::text(json_pretty(
                        &serde_json::json!({"status":"extension_pending_or_blocked","already_running":true,"version_note":cycle.older_version_note(),"scope":scope,"desired_config_digest":digest,"completion_confirmed":false,"next":"Check destination protection status. The existing process must report a fresh matching destination cycle; do not launch a duplicate or repeat funding."}),
                    )),
                ])));
            }
            // The daemon already watches this exact scope and has not yet reported a healthy cycle for it (a lagging
            // RPC, a poll in flight). That is a wait, not a refusal: the answer says so, starts nothing, and points at the read.
            revalidate_scope()?;
            return Ok(StartGate::Answer(CallToolResult::success(vec![
                Content::text(json_pretty(
                    &serde_json::json!({"status":"verifying","already_running":true,"version_note":cycle.older_version_note(),"scope":scope,"cycle":cycle,"healthy":false,
                    "next":"get_onboarding_status until protection.status is healthy; nothing is started twice"}),
                )),
            ])));
        }
    }
    if !cfg!(unix) {
        return Err(McpError::invalid_params(
            "This host cannot start a supported user watchdog process. Use a host runtime that can run orbit-watchdog and report its verified cycle.",
            None,
        ));
    }
    // The runtime lock decides, before anything else is read. A running watchdog (an independent host process
    // too) holds it for its whole life, so a refusal means one really is running; a free lock means none is.
    let runtime = claim_watchdog_runtime(state)?;
    Ok(StartGate::Start { startup, runtime })
}

/// Take the watchdog runtime lock for a new start, or refuse in plain words because a running watchdog holds it.
#[cfg(feature = "write")]
fn claim_watchdog_runtime(
    state: &std::path::Path,
) -> Result<crate::watchdog_runtime::RuntimeLock, McpError> {
    crate::watchdog_runtime::RuntimeLock::claim_for_start(state)
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))
}

/// `next` after the inputs are recorded while the wait between actions isn't chosen yet, so setup doesn't
/// stop on it later.
/// What `record_access_code` answers.
pub(crate) fn record_access_code_body(
    settings: &Settings,
    outcome: crate::access_code::CheckOutcome,
) -> serde_json::Value {
    use crate::access_code::CheckOutcome;
    let next = match outcome {
        CheckOutcome::Accepted => {
            "Relay `message`, then continue setup in the same turn: call get_onboarding_status and follow its next."
        }
        CheckOutcome::NeedsAccessCode | CheckOutcome::Invalid => {
            "Relay `message` as it stands and wait for the owner's access code; pass it to record_access_code as they type it."
        }
        CheckOutcome::TryLater | CheckOutcome::SlowDown => {
            "Relay `message`. Do not retry on your own; call record_access_code again when the owner says to try again."
        }
        CheckOutcome::CountryNotSupported => crate::access_code::country_refusal_for(settings).1,
        CheckOutcome::ResidenceNeeded | CheckOutcome::ResidencePending => crate::residence::NEXT,
    };
    // A country refusal on an install whose wallet already exists says so.
    let message = match outcome {
        CheckOutcome::CountryNotSupported => crate::access_code::country_refusal_for(settings).0,
        other => other.message(),
    };
    serde_json::json!({
        "state": outcome.state(),
        "message": message,
        "access_code": crate::access_code::status_json(settings),
        "next": next,
    })
}

/// record_access_code's error for a residence answer: `data.code`, `data.link`, `data.owner_words`
/// and `data.next`, with the access-code status. A residence answer whose link Orbit didn't keep reads
/// as a check that couldn't be made.
pub(crate) fn record_access_code_residence(settings: &Settings) -> McpError {
    match crate::access_code::kept_residence_check(&settings.state_dir()) {
        Some(check) => {
            let mut data = check.data();
            data["access_code"] = crate::access_code::status_json(settings);
            McpError::invalid_request(check.owner_words(), Some(data))
        }
        None => McpError::invalid_request(
            crate::access_code::TRY_LATER,
            Some(serde_json::json!({
                    "code": crate::access_code::CheckOutcome::TryLater.state(),
                    "owner_words": crate::access_code::TRY_LATER,
                "next": "Relay owner_words. Do not retry on your own; call record_access_code again when the owner says to try again.",
            })),
        ),
    }
}

/// Added to record_access_code's `next` when the code wasn't accepted and the Terms are still to be accepted.
pub(crate) const TERMS_NOT_RECORDED_NEXT: &str = "Nothing was recorded for Orbit's Terms either. When you pass a code again, pass shown_terms_hash with it only if the owner had seen the first question before sending their code.";

/// What the access-code step records for Orbit's Terms once the code check answered accepted. `None`: nothing
/// came with the code that could accept. The owner's own reply that agrees is recorded as before. Otherwise the
/// code itself is the acceptance, when `action` (read before the check) was the access code, the agent passed
/// the hash of the question it showed first, and the reply passed with it doesn't object.
pub(crate) fn terms_with_code(
    state_dir: &std::path::Path,
    action: crate::terms::NoticeAction,
    terms_reply: Option<&str>,
    shown_terms_hash: Option<&str>,
    now: i64,
) -> Option<Result<(), crate::terms::Refusal>> {
    use crate::terms;
    if terms_reply.is_some_and(terms::reply_accepts) {
        return terms_reply.map(|reply| {
            terms::accept_from_agent(state_dir, terms::VERSION, &terms::text_hash(), reply, now)
        });
    }
    let by_action =
        action == terms::NoticeAction::AccessCode && !terms_reply.is_some_and(terms::reply_objects);
    match shown_terms_hash {
        // Already accepted (on the page, say): the hash has nothing left to state.
        Some(_) if by_action && terms::accepted_current(state_dir) => None,
        Some(hash) if by_action => Some(terms::accept_by_action(state_dir, action, hash, now)),
        _ => terms_reply.map(|_| Err(terms::Refusal::NeedsReply)),
    }
}

/// `next` on record_access_code when the code is kept and the Terms are still to be accepted.
pub(crate) const CODE_KEPT_TERMS_NEXT: &str = "The access code is kept; only Orbit's Terms are left, and they weren't accepted with it (Orbit needs the person's own reply \"I accept\" to the Terms this Orbit shows). Relay `message` and terms.message, then show terms.question exactly as written and wait for the owner's own reply; pass it whole to record_terms_reply as user_reply. Never accept for them.";

/// `terms` on record_access_code / record_terms_reply answers. `None` means nothing was passed that could
/// accept: while the Terms are still needed the answer asks for them, otherwise it says nothing.
pub(crate) fn terms_answer(
    settings: &Settings,
    result: Option<Result<(), crate::terms::Refusal>>,
    body: &mut serde_json::Value,
) {
    let accepted = crate::terms::accepted_current(&settings.state_dir());
    let answer = match result {
        Some(Ok(())) => serde_json::json!({"state": "accepted", "message": crate::terms::ACCEPTED}),
        Some(Err(r)) => serde_json::json!({
            "state": r.state(),
            "message": r.message(),
            "question": crate::access_code::first_question(settings),
        }),
        None if accepted || !crate::terms::needed(settings) => return,
        None => serde_json::json!({
            "state": crate::terms::Refusal::NeedsReply.state(),
            "message": crate::terms::NEEDS_REPLY,
            "question": crate::access_code::first_question(settings),
        }),
    };
    body["terms"] = answer;
    if body["terms"]["state"] != "accepted" && body.get("next").is_some() {
        body["next"] = serde_json::json!(
            "Relay `message` and terms.message, then show terms.question exactly as written and wait for the owner's own reply; pass it whole to record_terms_reply as user_reply."
        );
    }
}

/// Said on `record_quick_setup_inputs` when the defaults were recorded before the package catalog
/// could be read (it needs the access key, which is set up once the wallet exists).
pub(crate) const DEFAULT_PACKAGES_NOT_KNOWN_YET: &str = "The defaults are recorded, but recorded.setup_plan.package_ids holds only the required packages for now: the full list of default packages can be read once the wallet exists and its free access key is set up. Do not name packages to the owner yet. When run_quick_setup then returns corridor.default_package_ids, pass those to select_setup_packages and name those packages to the owner in that same reply; do not ask again.";

/// `next` of record_rpc_profile once the owner's setup answers are recorded.
const CONNECTION_CHANGED_NEXT: &str = "The network connection is saved. The owner's answers are already recorded, so don't ask again. Follow get_onboarding_status.next.";

fn inputs_recorded_wait_next() -> &'static str {
    "Your wallets and approval threshold are recorded. One question is left before setup runs: ask the user module_wait.question, or for their care level (it sets the wait), and record the answer by calling record_quick_setup_inputs again with the same answers plus module_cooldown_seconds or preset. Then follow that answer's next."
}

// A read-only build cannot reconcile the write pipeline's approval journals.
// Preserve existing consent whenever such history exists; the owner service can
// inspect the exact original operations before allowing new terms.
#[cfg(not(feature = "write"))]
fn refuse_uninspectable_approval_history(state: &std::path::Path) -> Result<(), McpError> {
    match std::fs::symlink_metadata(state.join("subscription-approvals")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(McpError::invalid_params(
            "Recover subscription approval history through the write-enabled owner service before changing payment terms",
            None,
        )),
    }
}

/// A recorded new deployment must finish its intended-owner handoff before
/// owner-export guidance can advance it. Adopted Safes have no such provenance.
fn new_setup_handoff_pending(
    store: &crate::onboard::quick_setup::Store,
    chain: &str,
    safe: Address,
    quick_setup: &serde_json::Value,
) -> bool {
    use crate::onboard::quick_setup::QuickSetupState as Step;
    // Collected inputs establish new-Safe intent. Address observations alone
    // may be adopted during a read and must not create a transfer obligation.
    let started = !matches!(store.get(chain, Step::CollectInputs), Ok(None));
    if !started {
        return false;
    }
    // Quick-setup receipts are chain-keyed, but more than one configured Safe
    // may share that chain. Positive provenance for another deployed Safe
    // cannot impose its handoff on this target. Unknown provenance keeps the
    // conservative hold; zero-address setup has not discovered its Safe yet.
    if safe != Address::ZERO
        && let Ok(Some(deployed)) = store.get(chain, Step::SafeDeployed)
        && let Some(actual) = deployed.actual
        && actual != Address::ZERO
        && actual != safe
    {
        return false;
    }
    let verdict = quick_setup[chain]["steps"]
        .as_array()
        .and_then(|steps| {
            steps
                .iter()
                .find(|step| step["state"] == "ownership_transferred")
        })
        .and_then(|step| step["verdict"].as_str());
    match verdict {
        Some("done") => false,
        Some("not_done" | "contradicted" | "unknown" | "waiting") => true,
        _ => !matches!(store.get(chain, Step::OwnershipTransferred), Ok(Some(_))),
    }
}

impl Service {
    /// `protection.state`: the protection status's word for it, so the setup page needs no rule of
    /// its own to tell a stopped watchdog from one that never started.
    #[cfg(feature = "write")]
    fn add_protection_state(&self, body: &mut serde_json::Value) {
        if !body["protection"].is_object() {
            return;
        }
        let pending =
            crate::watchdog_restart::pending_restart(&self.settings().state_dir()).is_some();
        let now = chrono::Utc::now().timestamp();
        let entry = crate::owner::protection_status::entry("", &body["protection"], pending, now);
        body["protection"]["state"] = entry["state"].clone();
    }

    /// The status's `readiness` for the wallet it is about (`batch_prerequisites.machine`, else
    /// `safe`), or `None` when it names no configured wallet. Protection is the protection status's
    /// entry for this verdict, with its last good answer, so it says what the owner page says.
    #[cfg(feature = "write")]
    pub(crate) fn readiness_of(&self, body: &serde_json::Value) -> Option<serde_json::Value> {
        use crate::owner::{needs_sources, protection_status, readiness};
        let settings = self.settings();
        let machine = body["batch_prerequisites"]["machine"]
            .as_str()
            .or(body["safe"].as_str())?;
        let cfg = settings.machines.get(machine)?;
        let state_dir = settings.state_dir();
        let now = chrono::Utc::now().timestamp();
        let protection = body["protection"].is_object().then(|| {
            let restart_pending = crate::watchdog_restart::pending_restart(&state_dir).is_some();
            protection_status::with_last_good(
                protection_status::entry(machine, &body["protection"], restart_pending, now),
                protection_status::load_saved(&state_dir).get(machine),
                now,
            )
        });
        let facts = readiness::Facts {
            protection,
            unrooted: self.unrooted_reason(machine).is_some(),
            plan_notice: readiness::plan_notice(
                &state_dir,
                machine,
                readiness::renewal_on(&self.pipeline().mandates, machine),
            ),
            connections_waiting: needs_sources::connections_wait(&settings, cfg),
        };
        Some(readiness::build(body, &facts, now))
    }

    /// Whether the first setup of `machine` is complete, the one predicate get_onboarding_status and
    /// generate_onboarding_batch share (see `root_update::first_setup_complete`).
    pub(crate) fn first_setup_complete(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> bool {
        #[cfg(feature = "write")]
        let record = self.setup_record(machine);
        // The read-only build never writes a binding.
        #[cfg(not(feature = "write"))]
        let record = crate::onboard::root_update::SetupRecord::Absent;
        let local_root_active = self
            .library_map(machine)
            .ok()
            .and_then(|m| m.get(machine).map(|l| !l.is_placeholder()))
            .unwrap_or(false)
            && !self.inner.unrooted.read().unwrap().contains_key(machine);
        crate::onboard::root_update::first_setup_complete(
            cfg.rootfile.is_some(),
            record,
            local_root_active,
        )
    }

    /// The add-a-network setups still in progress from `source`, for
    /// `get_onboarding_status`'s `add_chain_in_progress`. A network whose Safe
    /// finished its first setup is not in progress, by the same predicate.
    pub(crate) fn add_chain_in_progress(
        &self,
        source: &str,
    ) -> Vec<crate::onboard::setup_scope::Identity> {
        crate::onboard::setup_scope::in_progress_for_source(
            &self.settings(),
            source,
            |name, cfg| self.first_setup_complete(name, cfg),
        )
    }

    /// Every package this setup installed declares no positions on the Safe's network, so it owes no
    /// instruction root (the same reading `batch_prerequisites.configuration_only` gives).
    pub(crate) fn configuration_only_setup(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> bool {
        let plan = crate::onboard::setup_plan::resolve(&self.settings().state_dir(), &cfg.chain)
            .ok()
            .flatten();
        crate::chain::chain_id_for(&cfg.chain).is_some_and(|id| {
            crate::packages::configuration_only(
                &crate::packages::setup_scoped(
                    &self.inner.packages.list(machine).unwrap_or_default(),
                    plan.as_ref().map(|p| p.package_ids.as_slice()),
                    cfg.rootfile.is_some(),
                ),
                id,
            )
        })
    }

    /// Whether `machine`'s setup owes the owner's limits (a mandate), the one answer the status's mandate
    /// stages, `compose_root`'s gate and the owner page's `batch_prerequisites.mandate` share. The selection is
    /// what is installed on the Safe AND, while its first setup is in progress, the chain's recorded setup plan.
    /// Each id is read the way `compose_root` reads it ([`Service::mandate_required_for_ids`]: the installed
    /// signed manifest, else fail closed unless it is a corridor package); any optional package owes the step.
    pub(crate) fn setup_limits_owed(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> bool {
        let first_done = self.first_setup_complete(machine, cfg);
        let mut ids: Vec<String> = self
            .inner
            .packages
            .list(machine)
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.package_id)
            .collect();
        if !first_done
            && let Ok(Some(plan)) =
                crate::onboard::setup_plan::resolve(&self.settings().state_dir(), &cfg.chain)
        {
            for id in plan.package_ids {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        self.mandate_required_for_ids(machine, ids.iter().cloned())
            || crate::onboard::optional_packages::need_while_setting_up(first_done, &ids)
                == crate::onboard::corridor::MandateNeed::Required
    }
}

#[cfg(feature = "write")]
impl Service {
    /// Where setup stands after a mandate is in force: the `next` of get_onboarding_status for the first
    /// governed Safe this Orbit runs, within a short budget. `None` when it cannot say, and the answer then
    /// points at that tool. A bounded READ, so it lives beside that read rather than among the write tools,
    /// whose bounds are pinned to the two write paths.
    pub(crate) async fn setup_next_after_mandate(
        &self,
        safes: &serde_json::Value,
    ) -> Option<String> {
        let settings = self.settings();
        let machine = safes
            .as_array()?
            .iter()
            .filter_map(|s| s.as_str())
            .find(|s| settings.machines.contains_key(*s))
            .map(str::to_string);
        // Only `next` is read here.
        let status = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            self.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine,
                chain: None,
            })),
        )
        .await
        .ok()?
        .ok()?;
        let text = status.content.first()?.as_text()?.text.clone();
        let v: serde_json::Value = serde_json::from_str(&text).ok()?;
        v["next"]
            .as_str()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string)
    }
}

/// Whether setup has begun on this computer: a Safe was set up
/// ([`crate::onboard::setup_scope::any_set_up`]), or the owner's answers are recorded for a network.
fn setup_started(settings: &Settings) -> bool {
    let store = crate::onboard::quick_setup::Store::new(settings.state_dir().join("quick-setup"));
    crate::onboard::setup_scope::any_set_up(settings)
        || crate::kit_chain::SUPPORTED
            .iter()
            .chain(crate::kit_chain::EXISTING_SAFE_NETWORKS.iter())
            .any(|c| {
                store
                    .get(
                        c.key,
                        crate::onboard::quick_setup::QuickSetupState::CollectInputs,
                    )
                    .ok()
                    .flatten()
                    .is_some()
            })
}

impl Service {
    /// Where chat takes over: the agent's key first, or, once it exists, from where setup was.
    fn chat_setup_next(&self, settings: &Settings) -> &'static str {
        let key = settings.state_dir().join("keystore").join("operator.json");
        if self.signer_operator().is_some() || key.exists() {
            crate::onboard::linear::CONTINUE_IN_CHAT
        } else {
            crate::onboard::linear::keystore_next()
        }
    }
}

/// An owner batch that was already prepared (its reviewed artifact exists) and has not run is not offered
/// for generation again; `next` points at its status instead.
pub(crate) fn mark_existing_review(
    prereq: &mut serde_json::Value,
    review_exists: bool,
    execution_confirmed: bool,
) {
    if !review_exists || execution_confirmed {
        return;
    }
    prereq["can_generate"] = serde_json::json!(false);
    prereq["owner_batch_ready"] = serde_json::json!(true);
    prereq["next"] = serde_json::json!(
        "The owner batch is already prepared; do not generate it again. Follow this status's `next`: it says whether to send it, have the owner import the file, or wait for their approval."
    );
}

/// While the destination's owners are still to be recorded, the add-network context carries the source
/// Safe's CURRENT owners, read on chain (`copied_owners`), and no longer asks for a separate review of the
/// saved ones (`inheritance_requires_review` false). Added after the revision is computed, so the revision
/// the add-network calls check is unchanged. A failed read leaves the context as it was.
async fn copy_source_owners(settings: &Settings, source: &str, context: &mut serde_json::Value) {
    if !context["destination"]["recorded_inputs"].is_null() {
        return;
    }
    let Ok(source) = crate::onboard::add_chain_context::source(settings, source) else {
        return;
    };
    if let Ok(copied) =
        crate::onboard::copied_owners::read_fresh(&settings.state_dir(), &source).await
    {
        context["copied_owners"] = copied.view(&source);
        context["inheritance_requires_review"] = serde_json::json!(false);
    }
}

/// Completion's `next` with the one backup reminder in front when the backup is still unsaved, postponed or
/// never asked. Saved, or no keys on this host: `next` unchanged. The reminder offers; it never postpones.
#[cfg(feature = "write")]
pub(crate) fn completion_next_with_backup(recovery: &serde_json::Value, next: String) -> String {
    let has_keys = recovery["keys"].as_array().is_some_and(|k| !k.is_empty());
    if !has_keys || recovery["saved_by_user"] == true {
        return next;
    }
    let why = if recovery["deferred"] == true {
        "the user chose to save their recovery backup later and it is still unsaved"
    } else {
        "the recovery backup is still unsaved"
    };
    format!(
        "One thing is still open: {why}, so this host is the only place those keys exist. Say that in one sentence and offer to hand it over now — from the owner page, or orbit-mcp recovery-export in their own terminal. If they want to do it later, call defer_recovery_backup only on their word. It is not one of the moves below. {next}"
    )
}

#[cfg(all(test, feature = "write"))]
mod completion_backup_tests {
    use super::completion_next_with_backup;

    fn provisioned() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let ks = dir.path().join("keystore");
        std::fs::create_dir_all(&ks).unwrap();
        std::fs::write(
            ks.join("operator.json"),
            r#"{"address":"00000000000000000000000000000000000000aa","crypto":{}}"#,
        )
        .unwrap();
        dir
    }

    /// Completion asks for an unsaved backup, postponed or not.
    #[test]
    fn completion_asks_for_an_unsaved_or_postponed_backup() {
        let dir = provisioned();
        let unsaved =
            completion_next_with_backup(&crate::recovery::status(dir.path()), "MOVES".into());
        assert!(unsaved.starts_with("One thing is still open"), "{unsaved}");
        assert!(unsaved.contains("still unsaved"), "{unsaved}");
        assert!(unsaved.ends_with("MOVES"), "{unsaved}");
        crate::recovery::defer(dir.path()).unwrap();
        let later =
            completion_next_with_backup(&crate::recovery::status(dir.path()), "MOVES".into());
        assert!(
            later.contains("chose to save their recovery backup later"),
            "{later}"
        );
    }

    #[test]
    fn a_saved_backup_or_no_keys_leaves_next_alone() {
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            completion_next_with_backup(&crate::recovery::status(empty.path()), "M".into()),
            "M"
        );
        let saved = serde_json::json!({"keys": [{"role": "operator"}], "saved_by_user": true});
        assert_eq!(completion_next_with_backup(&saved, "M".into()), "M");
    }
}

#[cfg(all(test, feature = "write"))]
mod guardian_needs_gas_tests {
    /// A guardian out of gas reads as a state with its top-up, in plain words with the amount, never "not verified".
    #[test]
    fn a_guardian_out_of_gas_offers_its_top_up() {
        let plan = serde_json::json!({"revision": "0x01", "plain": {"amount": "0.000751 ETH"}});
        let v = super::guardian_needs_gas_answer("base", Some(plan), &serde_json::json!({}), false);
        assert_eq!(v["status"], "needs_gas");
        let words = v["owner_words"].as_str().unwrap();
        assert!(
            words.contains("needs network fees") && words.contains("0.000751 ETH"),
            "{words}"
        );
        assert!(
            !words.contains("verified") && !words.contains('_'),
            "{words}"
        );
        assert_eq!(v["protection_plan"]["revision"], "0x01");
        let none = super::guardian_needs_gas_answer("base", None, &serde_json::json!({}), false);
        assert!(
            none["owner_words"]
                .as_str()
                .unwrap()
                .contains("needs network fees")
        );
    }
}

#[cfg(all(test, feature = "write"))]
mod needs_gas_preapproved_tests {
    /// C7P (c): what the setup already approved is not asked again, and the status sentence is
    /// the true one: off when nothing watches, still on (but unable to pay for a pause) when the
    /// watchdog runs.
    #[test]
    fn an_approved_top_up_is_not_asked_again_and_says_the_true_status() {
        let plan = serde_json::json!({"revision": "0x01", "already_approved_by": "setup_permission",
            "plain": {"amount": "0.00025 ETH"}});
        for (watching, status) in [
            (false, "Protection is off."),
            (
                true,
                "Protection is still on, but its wallet can't pay for an emergency pause.",
            ),
        ] {
            assert_eq!(super::needs_gas_status_sentence(watching), status);
            let v = super::guardian_needs_gas_answer(
                "base",
                Some(plan.clone()),
                &serde_json::json!({}),
                watching,
            );
            let words = v["owner_words"].as_str().unwrap();
            assert_eq!(
                words,
                format!(
                    "Your protection wallet on Base needs network fees. {status} Your setup already approved this top-up of 0.00025 ETH from your wallet, so your agent or your Orbit page can send it without asking you again."
                )
            );
            assert!(!words.contains("Approve"), "{words}");
            assert_eq!(v["next"], super::NEEDS_GAS_PREAPPROVED_NEXT);
        }
        // Not covered: the owner is asked, as before.
        let asked = super::guardian_needs_gas_answer(
            "base",
            Some(
                serde_json::json!({"revision": "0x01", "already_approved_by": null, "plain": {"amount": "0.00025 ETH"}}),
            ),
            &serde_json::json!({}),
            false,
        );
        assert!(
            asked["owner_words"]
                .as_str()
                .unwrap()
                .contains("Approve the top-up")
        );
    }
}

#[cfg(all(test, feature = "write"))]
mod missing_packages_tests {
    use serde_json::json;

    /// Right after the limits are signed, generate can run before the setup run installs a settled selection:
    /// a short, retryable wait in plain words; a failed install keeps the plain refusal, and the access steps
    /// keep their own codes.
    #[test]
    fn a_settled_selection_being_installed_is_a_short_wait_not_a_failure() {
        let missing = vec!["dialectic/gas-top-up".to_string()];
        let code = |rows: Option<serde_json::Value>| {
            let e = super::missing_packages_refusal(
                "Selected packages are not installed",
                &missing,
                rows.as_ref(),
                true,
            );
            (e.data.clone().unwrap(), e.message.to_string())
        };
        let (data, message) = code(None);
        assert_eq!(data["code"], "packages_installing");
        assert_eq!(data["retry"], true);
        assert_eq!(message, super::PACKAGES_INSTALLING);
        let (data, _) = code(Some(
            json!([{"package_id": "dialectic/starter-kit", "already": true}]),
        ));
        assert_eq!(data["code"], "packages_installing");
        let (data, message) = code(Some(json!([
            {"package_id": "dialectic/gas-top-up", "ok": false, "error": "boom"}])));
        assert_eq!(data["code"], "packages_not_installed");
        assert_eq!(data["retry"], false);
        assert!(message.contains("not installed"), "{message}");
        let (data, _) = code(Some(json!([
            {"package_id": "dialectic/gas-top-up", "status": "waiting_for_package_access"}])));
        assert_eq!(data["code"], "package_access_needed");
        let (data, _) = code(Some(json!([
            {"package_id": "dialectic/gas-top-up", "code": "paid_access_pending"}])));
        assert_eq!(data["code"], "paid_access_pending");
        assert_eq!(data["retry"], true);
        // With no live setup run, nothing is "installing": the plain not-installed answer, pointing at the setup step.
        let e = super::missing_packages_refusal("x", &missing, None, false);
        let data = e.data.unwrap();
        assert_eq!(data["code"], "packages_not_installed");
        assert_eq!(data["retry"], false);
        assert_eq!(data["next_action"]["tool"], "run_quick_setup");
        assert_eq!(e.message, super::PACKAGES_WAIT_FOR_SETUP);
    }

    /// Packages installed but their permissions not yet composed is the same short wait as an install, never a bare
    /// refusal the page shows as "couldn't be prepared".
    #[test]
    fn selected_permissions_not_composed_yet_is_a_wait() {
        let missing = vec!["dialectic/gas-top-up".to_string()];
        let live = super::uncomposed_permissions_refusal(&missing, true);
        let data = live.data.unwrap();
        assert_eq!(data["code"], "packages_installing");
        assert_eq!(data["retry"], true);
        assert_eq!(live.message, super::PACKAGES_INSTALLING);
        let idle = super::uncomposed_permissions_refusal(&missing, false);
        let data = idle.data.unwrap();
        assert_eq!(data["code"], "packages_not_installed");
        assert_eq!(data["retry"], false);
        assert_eq!(data["next_action"]["tool"], "run_quick_setup");
        assert_eq!(idle.message, super::PACKAGES_WAIT_FOR_SETUP);
    }
}

#[cfg(test)]
mod rpc_scope_tests {
    use super::*;
    use crate::onboard::{add_chain_context, setup_scope};
    use std::sync::Arc;
    use tokio::sync::Notify;

    async fn endpoint(
        chain_id: u64,
        hold: bool,
    ) -> (
        String,
        Arc<Notify>,
        Arc<Notify>,
        tokio::task::JoinHandle<()>,
    ) {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handler = {
            let entered = entered.clone();
            let release = release.clone();
            move |axum::Json(v): axum::Json<serde_json::Value>| {
                let entered = entered.clone();
                let release = release.clone();
                async move {
                    if hold {
                        entered.notify_one();
                        release.notified().await;
                    }
                    axum::Json(
                        serde_json::json!({"jsonrpc":"2.0","id":v["id"],"result":format!("0x{chain_id:x}")}),
                    )
                }
            }
        };
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new().route("/", axum::routing::post(handler)),
            )
            .await
            .unwrap();
        });
        (url, entered, release, server)
    }
    fn save_config(svc: &Service) -> Vec<u8> {
        let bytes = toml::to_string(&svc.settings()).unwrap().into_bytes();
        std::fs::write(svc.settings().config_path(), &bytes).unwrap();
        bytes
    }
    fn add_scope(svc: &Service) -> setup_scope::Scope {
        let cfg = svc.settings().machines["demo"].clone();
        let mut scope = setup_scope::Scope {
            expected_destination_chain_id: 8453,
            source_safe: Some("demo".into()),
            expected_source_safe: Some(cfg.safe),
            expected_source_chain_id: Some(1),
            return_to: Some(add_chain_context::ReturnTo::ManageNetworks),
            ..Default::default()
        };
        scope.context_revision = rpc_setup_context(&svc.settings(), "base", Some(&scope))
            .unwrap()
            .unwrap()["revision"]
            .as_str()
            .map(str::to_owned);
        scope
    }
    fn args(chain: &str, url: &str, scope: Option<setup_scope::Scope>) -> RecordRpcProfileArgs {
        RecordRpcProfileArgs {
            replace_private: None,
            confirm: None,
            signature: None,
            signer_address: None,
            kind: "private".into(),
            url: Some(url.into()),
            urls: vec![],
            chain: Some(chain.into()),
            setup_scope: scope,
        }
    }
    #[tokio::test]
    async fn stale_present_or_missing_scope_refuses_before_probe_or_write() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let bytes = save_config(&svc);
        let current = add_scope(&svc).context_revision.unwrap();
        // A stale revision in the five-part form: what the user confirmed differs from what is read now.
        let mut parts: Vec<String> = current.split('.').map(str::to_owned).collect();
        parts[3] = parts[3]
            .chars()
            .map(|c| if c == '0' { '1' } else { '0' })
            .collect();
        let mut stale = add_scope(&svc);
        stale.context_revision = Some(parts.join("."));
        // A revision in the older four-part form is refused on its own.
        let mut older = add_scope(&svc);
        older.context_revision = Some("a.b.c.d".into());
        for (scope, expected) in [
            (Some(stale), "context changed"),
            (Some(older), "from an older Orbit"),
            (None, "explicit source"),
        ] {
            let error = svc
                .record_rpc_profile(Parameters(args("base", "http://127.0.0.1:1", scope)))
                .await
                .unwrap_err();
            assert!(error.message.contains(expected), "{}", error.message);
            assert_eq!(std::fs::read(svc.settings().config_path()).unwrap(), bytes);
        }
        assert!(crate::onboard::rpc_choice::load(dir.path()).is_none());
    }
    #[tokio::test]
    async fn in_flight_source_change_cannot_save_rpc() {
        let dir = tempfile::tempdir().unwrap();
        let svc = Arc::new(crate::tools::tests::offline_service(dir.path()).await);
        let bytes = save_config(&svc);
        let scope = add_scope(&svc);
        let (url, entered, release, server) = endpoint(8453, true).await;
        let running = {
            let svc = svc.clone();
            tokio::spawn(async move {
                svc.record_rpc_profile(Parameters(args("base", &url, Some(scope))))
                    .await
            })
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
            .await
            .unwrap();
        // Actual runtime configuration changes while the HTTP identity read waits.
        svc.inner
            .settings
            .write()
            .unwrap()
            .machines
            .get_mut("demo")
            .unwrap()
            .module = Address::repeat_byte(9);
        release.notify_one();
        assert!(running.await.unwrap().is_err());
        assert_eq!(std::fs::read(svc.settings().config_path()).unwrap(), bytes);
        assert!(crate::onboard::rpc_choice::load(dir.path()).is_none());
        server.abort();
    }
    #[tokio::test]
    async fn in_flight_config_edit_is_preserved_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let svc = Arc::new(crate::tools::tests::offline_service(dir.path()).await);
        save_config(&svc);
        let scope = add_scope(&svc);
        let (url, entered, release, server) = endpoint(8453, true).await;
        let running = {
            let svc = svc.clone();
            tokio::spawn(async move {
                svc.record_rpc_profile(Parameters(args("base", &url, Some(scope))))
                    .await
            })
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
            .await
            .unwrap();
        let mut edited = std::fs::read(svc.settings().config_path()).unwrap();
        edited.extend_from_slice(b"\n# independent config edit\n");
        std::fs::write(svc.settings().config_path(), &edited).unwrap();
        release.notify_one();
        assert!(running.await.unwrap().is_err());
        assert_eq!(std::fs::read(svc.settings().config_path()).unwrap(), edited);
        assert!(crate::onboard::rpc_choice::load(dir.path()).is_none());
        server.abort();
    }
    /// On add-a-network, Orbit's public profile sent over a network whose connection is the owner's own keeps the
    /// own connection, writes nothing, and still answers the current setup_context so the page goes on.
    #[tokio::test]
    async fn add_network_keeps_the_own_connection_and_answers_the_context() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        svc.inner.settings.write().unwrap().rpc_urls.insert(
            "base".into(),
            crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
        );
        let bytes = save_config(&svc);
        let scope = add_scope(&svc);
        let mut public = args("base", "", Some(scope.clone()));
        public.kind = "public".into();
        public.url = None;
        let response = body(svc.record_rpc_profile(Parameters(public)).await.unwrap());
        assert_eq!(response["kept_private"], true, "{response}");
        assert_eq!(response["kind"], "private");
        assert!(!response.to_string().contains("127.0.0.1"), "{response}");
        assert_eq!(
            rpc_setup_context(&svc.settings(), "base", Some(&scope))
                .unwrap()
                .unwrap(),
            response["setup_context"]
        );
        assert_eq!(
            response["setup_context"]["revision"].as_str(),
            scope.context_revision.as_deref()
        );
        assert_eq!(std::fs::read(svc.settings().config_path()).unwrap(), bytes);
        assert_eq!(
            svc.settings().rpc_urls.get("base").map(|e| e.list()),
            Some(vec!["http://127.0.0.1:1".to_string()])
        );
    }
    /// A measured public endpoint written another way is still public; a different host is not.
    #[test]
    fn the_same_endpoint_written_differently_is_the_same() {
        assert!(same_endpoint(
            "https://base-rpc.publicnode.com",
            "https://BASE-RPC.publicnode.com/"
        ));
        assert!(same_endpoint(
            "https://a.example/v2",
            "https://a.example:443/v2/"
        ));
        assert!(!same_endpoint(
            "https://a.example/v2",
            "https://a.example/v3"
        ));
        assert!(!same_endpoint("https://a.example", "https://b.example"));
    }
    #[tokio::test]
    async fn context_refresh_allows_only_rpc_metadata_delta() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let scope = add_scope(&svc);
        let before = rpc_setup_context(&svc.settings(), "base", Some(&scope)).unwrap();
        let mut settings = svc.settings();
        settings.rpc_urls.insert(
            "base".into(),
            crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
        );
        let after = rpc_setup_context(&settings, "base", Some(&scope)).unwrap();
        assert_ne!(
            before.as_ref().unwrap()["revision"],
            after.as_ref().unwrap()["revision"]
        );
        assert!(rpc_context_transition_matches(
            before.as_ref(),
            after.as_ref()
        ));
        let mut unrelated = after.unwrap();
        unrelated["source"]["threshold"] = serde_json::json!(2);
        assert!(!rpc_context_transition_matches(
            before.as_ref(),
            Some(&unrelated)
        ));
    }

    fn body(result: CallToolResult) -> serde_json::Value {
        let text = result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
            .collect::<String>();
        serde_json::from_str(&text).unwrap()
    }
    #[tokio::test]
    async fn valid_add_chain_save_returns_actual_refreshed_context() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        // Avoid unrelated root/market reads in this HTTP/state test.
        {
            let mut settings = svc.inner.settings.write().unwrap();
            settings.machines.get_mut("demo").unwrap().rootfile = None;
            settings.machines.get_mut("demo").unwrap().swappers.clear();
        }
        save_config(&svc);
        let mut scope = add_scope(&svc);
        let old_revision = scope.context_revision.clone();
        let (url, _, _, server) = endpoint(8453, false).await;
        let response = body(
            svc.record_rpc_profile(Parameters(args("base", &url, Some(scope.clone()))))
                .await
                .unwrap(),
        );
        assert_eq!(
            response["setup_context"]["destination"]["rpc_status"],
            "configured_unverified"
        );
        assert_ne!(
            response["setup_context"]["revision"].as_str(),
            old_revision.as_deref()
        );
        assert_eq!(
            rpc_setup_context(&svc.settings(), "base", Some(&scope))
                .unwrap()
                .unwrap(),
            response["setup_context"]
        );
        scope.context_revision = response["setup_context"]["revision"]
            .as_str()
            .map(str::to_owned);
        setup_scope::validate(&svc.settings(), "base", Some(&scope)).unwrap();
        assert_eq!(svc.settings().state_dir(), dir.path());
        assert_eq!(
            svc.settings().rpc_urls["base"].primary(),
            Some(url.as_str())
        );
        // Same authorized endpoint/revision can be recorded again without losing scope.
        svc.record_rpc_profile(Parameters(args("base", &url, Some(scope))))
            .await
            .unwrap();
        server.abort();
    }
    #[tokio::test]
    async fn initial_no_safe_rpc_reload_retains_service_state_directory() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        svc.inner.settings.write().unwrap().machines.clear();
        save_config(&svc);
        // A fresh Orbit records its first RPC on the billed network.
        let (url, _, _, server) = endpoint(8453, false).await;
        let result = body(
            svc.record_rpc_profile(Parameters(args("base", &url, None)))
                .await
                .unwrap(),
        );
        assert!(result["setup_context"].is_null());
        assert!(svc.settings().machines.is_empty());
        assert_eq!(svc.settings().state_dir(), dir.path());
        assert_eq!(
            svc.settings().rpc_urls["base"].primary(),
            Some(url.as_str())
        );
        assert_eq!(
            crate::onboard::rpc_choice::load(dir.path()).unwrap().chain,
            "base"
        );
        server.abort();
    }

    /// Before the Safe exists, a changed connection asks the setup questions only while they are open.
    #[tokio::test]
    async fn a_changed_connection_does_not_ask_recorded_answers_again() {
        use crate::onboard::quick_setup::{QuickSetupInputs, QuickSetupState, Receipt, Store};
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        svc.inner.settings.write().unwrap().machines.clear();
        save_config(&svc);
        let (url, _, _, server) = endpoint(8453, false).await;
        let open = body(
            svc.record_rpc_profile(Parameters(args("base", &url, None)))
                .await
                .unwrap(),
        );
        let questions = crate::onboard::linear::collect_inputs_next();
        assert!(
            open["next"].as_str().unwrap().contains(questions),
            "{}",
            open["next"]
        );
        Store::new(dir.path().join("quick-setup"))
            .put(&Receipt {
                state: QuickSetupState::CollectInputs,
                chain: "base".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: Some(QuickSetupInputs {
                    signers: vec![Address::repeat_byte(1)],
                    threshold: 1,
                    tier: None,
                    preset: None,
                    balance_anchor: None,
                    allow_debt: None,
                }),
            })
            .unwrap();
        let answered = body(
            svc.record_rpc_profile(Parameters(args("base", &url, None)))
                .await
                .unwrap(),
        );
        assert_eq!(answered["next"], super::CONNECTION_CHANGED_NEXT);
        server.abort();
    }

    /// A setup on this network whose last run stopped before the end.
    fn unfinished_run(svc: &Service, chain: &str) {
        let store =
            crate::onboard::quick_setup::Store::new(svc.settings().state_dir().join("quick-setup"));
        crate::onboard::last_run::record(
            &store,
            &crate::onboard::last_run::LastRun::now(
                chain,
                "safe_deployed",
                false,
                Some("waiting for the owner".into()),
                None,
                vec![],
            ),
        );
    }
    fn plain(svc: &Service) {
        let mut settings = svc.inner.settings.write().unwrap();
        settings.machines.get_mut("demo").unwrap().rootfile = None;
        settings.machines.get_mut("demo").unwrap().swappers.clear();
    }
    fn destination_scope(svc: &Service) -> setup_scope::Scope {
        let cfg = svc.settings().machines["demo"].clone();
        setup_scope::Scope {
            destination_safe: Some("demo".into()),
            expected_destination_safe: Some(cfg.safe),
            expected_destination_chain_id: 1,
            ..Default::default()
        }
    }
    fn assert_connection_next(next: &str) {
        assert!(next.contains("active"), "{next}");
        for setup_word in [
            "record_quick_setup_inputs",
            "run_quick_setup",
            "configure_safe",
            "setup_plan",
            "deploy",
        ] {
            assert!(!next.contains(setup_word), "{setup_word}: {next}");
        }
    }

    /// A network whose Safe is already set up takes chain + kind + url alone, and the answer says nothing about setup.
    #[tokio::test]
    async fn set_up_chain_changes_connection_without_setup_scope() {
        crate::onboard::reference_rpc::skip_adoption_check_on_this_test_thread();
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        plain(&svc);
        save_config(&svc);
        let (url, _, _, server) = endpoint(1, false).await;
        let result = body(
            svc.record_rpc_profile(Parameters(args("mainnet", &url, None)))
                .await
                .unwrap(),
        );
        assert_connection_next(result["next"].as_str().unwrap());
        assert!(
            !result["next"]
                .as_str()
                .unwrap()
                .contains("restart_watchdog")
        );
        assert_eq!(result["watchdog_restart_required"], false);
        assert!(result["setup_context"].is_null());
        assert!(
            std::path::Path::new(result["config_backup"].as_str().unwrap()).exists(),
            "{result}"
        );
        assert_eq!(
            svc.settings().rpc_urls["mainnet"].primary(),
            Some(url.as_str())
        );
        assert_eq!(
            crate::onboard::rpc_choice::load(dir.path()).unwrap().chain,
            "mainnet"
        );
        server.abort();
    }

    /// A finished add-a-network binding plus a destination-only scope: a scope that names the configured Safe
    /// exactly is accepted on a set-up network, never revalidated against setup receipts.
    #[tokio::test]
    async fn set_up_chain_accepts_its_exact_destination_scope() {
        crate::onboard::reference_rpc::skip_adoption_check_on_this_test_thread();
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        plain(&svc);
        save_config(&svc);
        let cfg = svc.settings().machines["demo"].clone();
        setup_scope::bind(
            &svc.settings(),
            &setup_scope::Identity {
                chain: "mainnet".into(),
                chain_id: 1,
                safe: Some("demo".into()),
                address: Some(cfg.safe),
                module: Some(cfg.module),
                source_safe: Some("elsewhere".into()),
                source_address: Some(Address::repeat_byte(7)),
                source_chain_id: Some(8453),
            },
        )
        .unwrap();
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        crate::onboard::last_run::record(
            &store,
            &crate::onboard::last_run::LastRun::now(
                "mainnet",
                "complete",
                true,
                None,
                None,
                vec![],
            ),
        );
        let (url, _, _, server) = endpoint(1, false).await;
        let result = body(
            svc.record_rpc_profile(Parameters(args(
                "mainnet",
                &url,
                Some(destination_scope(&svc)),
            )))
            .await
            .unwrap(),
        );
        assert_connection_next(result["next"].as_str().unwrap());
        assert_eq!(
            svc.settings().rpc_urls["mainnet"].primary(),
            Some(url.as_str())
        );
        // A scope naming another identity is still refused, nothing saved.
        let mut wrong = destination_scope(&svc);
        wrong.expected_destination_safe = Some(Address::repeat_byte(8));
        let before = std::fs::read(svc.settings().config_path()).unwrap();
        assert!(
            svc.record_rpc_profile(Parameters(args("mainnet", &url, Some(wrong))))
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(svc.settings().config_path()).unwrap(), before);
        server.abort();
    }

    /// Safety properties hold on the short path: a wrong network refuses and leaves the config as it was.
    #[tokio::test]
    async fn set_up_chain_still_verifies_the_network_before_saving() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        plain(&svc);
        let before = save_config(&svc);
        let (url, _, _, server) = endpoint(8453, false).await;
        assert!(
            svc.record_rpc_profile(Parameters(args("mainnet", &url, None)))
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(svc.settings().config_path()).unwrap(), before);
        assert!(crate::onboard::rpc_choice::load(dir.path()).is_none());
        server.abort();
    }

    /// A running watchdog keeps its old connection until it is restarted.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn set_up_chain_names_the_watchdog_restart_when_one_runs() {
        crate::onboard::reference_rpc::skip_adoption_check_on_this_test_thread();
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        plain(&svc);
        save_config(&svc);
        let settings = svc.settings();
        let watchdog = crate::onboard::working_kit::render_watchdog_toml(
            &settings.rpc_urls,
            &settings
                .machines
                .iter()
                .map(|(n, m)| (n.clone(), m.chain.clone(), m.module, m.safe))
                .collect::<Vec<_>>(),
            &dir.path().join("guardian.json"),
        )
        .into_bytes();
        crate::watchdog_config::save(
            &crate::watchdog_runtime::directory(dir.path()).join("watchdog.toml"),
            &watchdog,
        )
        .unwrap();
        crate::watchdog_runtime::record(
            dir.path(),
            &crate::watchdog_runtime::digest(&watchdog),
            vec![],
            None,
        )
        .unwrap();
        let (url, _, _, server) = endpoint(1, false).await;
        let result = body(
            svc.record_rpc_profile(Parameters(args("mainnet", &url, None)))
                .await
                .unwrap(),
        );
        let next = result["next"].as_str().unwrap();
        assert_connection_next(next);
        assert!(next.contains("restart_watchdog"), "{next}");
        assert_eq!(result["watchdog_restart_required"], true);
        server.abort();
    }

    /// Every file under `dir`, path and bytes, for byte-for-byte comparison.
    fn snapshot(dir: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
        let mut out = std::collections::BTreeMap::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for entry in std::fs::read_dir(&d).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    out.insert(path.clone(), std::fs::read(&path).unwrap());
                }
            }
        }
        out
    }

    /// A configured Safe whose add-a-network setup progress is saved (answers, package selection, receipts through
    /// batch_proposed, a stopped run): chain + kind + url is accepted, only the URL changes, and the saved progress
    /// is untouched byte for byte.
    #[tokio::test]
    async fn configured_safe_with_saved_setup_progress_changes_only_the_url() {
        crate::onboard::reference_rpc::skip_adoption_check_on_this_test_thread();
        use crate::onboard::quick_setup::{QuickSetupState, Receipt, Store};
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        plain(&svc);
        save_config(&svc);
        let cfg = svc.settings().machines["demo"].clone();
        setup_scope::bind(
            &svc.settings(),
            &setup_scope::Identity {
                chain: "mainnet".into(),
                chain_id: 1,
                safe: Some("demo".into()),
                address: Some(cfg.safe),
                module: Some(cfg.module),
                source_safe: Some("elsewhere".into()),
                source_address: Some(Address::repeat_byte(7)),
                source_chain_id: Some(8453),
            },
        )
        .unwrap();
        let store = Store::new(dir.path().join("quick-setup"));
        let inputs: crate::onboard::quick_setup::QuickSetupInputs =
            serde_json::from_value(serde_json::json!({
                "signers": [Address::repeat_byte(0x11), Address::repeat_byte(0x12)],
                "threshold": 2
            }))
            .unwrap();
        for state in [
            QuickSetupState::CollectInputs,
            QuickSetupState::SafeDeployed,
            QuickSetupState::ModuleDeployed,
            QuickSetupState::BatchProposed,
        ] {
            let address = match state {
                QuickSetupState::SafeDeployed => Some(cfg.safe),
                QuickSetupState::ModuleDeployed => Some(cfg.module),
                _ => None,
            };
            store
                .put(&Receipt {
                    chain: "mainnet".into(),
                    state,
                    predicted: address,
                    actual: address,
                    inputs: (state == QuickSetupState::CollectInputs).then(|| inputs.clone()),
                    expected_owners: None,
                    detail: Default::default(),
                })
                .unwrap();
        }
        unfinished_run(&svc, "mainnet");
        let progress = snapshot(&dir.path().join("quick-setup"));
        let (url, _, _, server) = endpoint(1, false).await;
        let result = body(
            svc.record_rpc_profile(Parameters(args("mainnet", &url, None)))
                .await
                .unwrap(),
        );
        let next = result["next"].as_str().unwrap();
        assert_connection_next(next);
        assert!(next.contains("saved setup progress"), "{next}");
        assert!(result["setup_context"].is_null());
        assert_eq!(
            svc.settings().rpc_urls["mainnet"].primary(),
            Some(url.as_str())
        );
        assert_eq!(snapshot(&dir.path().join("quick-setup")), progress);
        // The exact destination-only scope is accepted the same way.
        let result = body(
            svc.record_rpc_profile(Parameters(args(
                "mainnet",
                &url,
                Some(destination_scope(&svc)),
            )))
            .await
            .unwrap(),
        );
        assert_connection_next(result["next"].as_str().unwrap());
        assert_eq!(snapshot(&dir.path().join("quick-setup")), progress);
        server.abort();
    }
}

#[cfg(all(test, feature = "write"))]
mod proposer_tests;

/// The initial-setup boundary applies to a FRESH start only: no configured Safe with a real address, no
/// add-chain source, and no recorded inputs on that chain. Resumed and added setups pass unchanged.
fn refuse_unavailable_initial_chain(
    settings: &Settings,
    chain: &str,
    scope: Option<&crate::onboard::setup_scope::Scope>,
) -> Result<(), McpError> {
    let configured = crate::onboard::setup_scope::any_set_up(settings);
    let adding = scope.is_some_and(|s| s.source_safe.is_some());
    let started = crate::onboard::quick_setup::Store::new(settings.state_dir().join("quick-setup"))
        .get(
            chain,
            crate::onboard::quick_setup::QuickSetupState::CollectInputs,
        )
        .ok()
        .flatten()
        .is_some();
    if configured || adding || started {
        return Ok(());
    }
    crate::kit_chain::initial_setup_availability(chain)
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))
}

#[cfg(test)]
mod initial_chain_gate_tests {
    use super::refuse_unavailable_initial_chain;
    use crate::onboard::quick_setup::{QuickSetupState, Receipt, Store};

    fn blank(dir: &std::path::Path) -> crate::settings::Settings {
        let mut settings: crate::settings::Settings = toml::from_str(&format!(
            "[mcp]\nposition_index_db = {:?}\naudit_log = {:?}\n[rpc_urls]\nmainnet = \"http://127.0.0.1:1\"\n",
            dir.join("t.db"),
            dir.join("audit.jsonl")
        ))
        .unwrap();
        settings.state_dir = Some(dir.to_path_buf());
        settings
    }

    #[test]
    fn a_fresh_kit_starts_only_on_the_billed_network() {
        let dir = tempfile::tempdir().unwrap();
        let settings = blank(dir.path());
        assert!(refuse_unavailable_initial_chain(&settings, "base", None).is_ok());
        let why = refuse_unavailable_initial_chain(&settings, "mainnet", None)
            .unwrap_err()
            .message
            .to_string();
        assert!(
            why.contains("Ethereum can be added after onboarding"),
            "{why}"
        );
        assert!(refuse_unavailable_initial_chain(&settings, "hyperevm", None).is_err());
    }

    #[test]
    fn recorded_inputs_add_chain_scope_and_a_configured_safe_all_pass() {
        let dir = tempfile::tempdir().unwrap();
        let settings = blank(dir.path());
        Store::new(dir.path().join("quick-setup"))
            .put(&Receipt {
                state: QuickSetupState::CollectInputs,
                chain: "mainnet".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
        assert!(refuse_unavailable_initial_chain(&settings, "mainnet", None).is_ok());
        assert!(
            refuse_unavailable_initial_chain(&settings, "hyperevm", None).is_err(),
            "work on one chain does not open another"
        );
        let scope = crate::onboard::setup_scope::Scope {
            source_safe: Some("base-safe".into()),
            expected_destination_chain_id: 999,
            ..Default::default()
        };
        assert!(refuse_unavailable_initial_chain(&settings, "hyperevm", Some(&scope)).is_ok());
        let configured = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        assert!(refuse_unavailable_initial_chain(&configured, "hyperevm", None).is_ok());
    }
}

/// The credential fact for THIS Safe. Another Safe's key is never this
/// Safe's entitlement, so it can only ever say `wrong_safe_only`.
pub(crate) fn credential_state(
    read: &crate::credentials::CredentialRead,
    any_other: bool,
    settlement_pending: bool,
) -> &'static str {
    use crate::credentials::CredentialRead as R;
    match read {
        R::Unreadable(_) => "unreadable",
        R::Exact if settlement_pending => "pending_settlement",
        R::Exact => "available",
        // Unsupported: a scoped key must be registered; never a reuse, never a quote.
        R::LegacyUnscoped => "legacy_unscoped",
        R::Missing if any_other => "wrong_safe_only",
        R::Missing => "missing",
    }
}

/// Where the ownership handoff stands, from typed evidence only: the receipt, the last broadcast record for
/// that step, and a live owner read.
pub(crate) fn handoff_state(
    receipt: bool,
    started_here: bool,
    broadcast: Option<&crate::onboard::last_run::BroadcastRecord>,
    operator_is_owner: Option<bool>,
) -> &'static str {
    if receipt {
        return "confirmed";
    }
    if !started_here {
        return "not_applicable";
    }
    match broadcast.map(|b| b.state.as_str()) {
        // The chain outranks the sidecar: a receipt, or the operator gone
        // from the owner set, means the transfer landed.
        Some("confirmed") => "confirmed",
        Some("unconfirmed") if operator_is_owner == Some(false) => "confirmed",
        Some("unconfirmed") => "broadcast_unconfirmed",
        Some("reverted") => "reverted",
        Some("send_failed") => "unknown",
        // No record: the live owner set decides. The operator gone means the
        // Safe is in its owners' hands; still there means the transfer has
        // not started; unreadable is no evidence at all.
        _ => match operator_is_owner {
            Some(false) => "confirmed",
            Some(true) => "not_started",
            None => "unknown",
        },
    }
}

#[cfg(test)]
mod typed_setup_facts_tests {
    use super::{credential_state, handoff_state};
    use crate::credentials::CredentialRead as R;
    use crate::onboard::last_run::BroadcastRecord;

    fn broadcast(state: &str) -> BroadcastRecord {
        BroadcastRecord {
            step: "ownership_transferred".into(),
            state: state.into(),
            tx_hash: Some("0xabc".into()),
            detail: String::new(),
            at_unix: 1,
            nonce: None,
        }
    }

    #[test]
    fn credential_state_never_lends_another_safes_key_or_hides_corruption() {
        assert_eq!(credential_state(&R::Exact, true, false), "available");
        assert_eq!(
            credential_state(&R::Exact, false, true),
            "pending_settlement"
        );
        assert_eq!(
            credential_state(&R::LegacyUnscoped, false, false),
            "legacy_unscoped"
        );
        assert_eq!(
            credential_state(&R::Missing, true, false),
            "wrong_safe_only"
        );
        assert_eq!(credential_state(&R::Missing, false, false), "missing");
        assert_eq!(
            credential_state(&R::Unreadable("bad json".into()), true, true),
            "unreadable"
        );
    }

    #[test]
    fn handoff_state_prefers_receipt_then_chain_then_broadcast_then_live_owners() {
        assert_eq!(
            handoff_state(true, true, Some(&broadcast("unconfirmed")), Some(true)),
            "confirmed"
        );
        assert_eq!(handoff_state(false, false, None, None), "not_applicable");
        assert_eq!(
            handoff_state(false, true, Some(&broadcast("unconfirmed")), Some(true)),
            "broadcast_unconfirmed"
        );
        assert_eq!(
            handoff_state(false, true, Some(&broadcast("unconfirmed")), None),
            "broadcast_unconfirmed"
        );
        assert_eq!(
            handoff_state(false, true, Some(&broadcast("unconfirmed")), Some(false)),
            "confirmed"
        );
        assert_eq!(
            handoff_state(false, true, Some(&broadcast("confirmed")), Some(true)),
            "confirmed"
        );
        assert_eq!(
            handoff_state(false, true, Some(&broadcast("reverted")), Some(true)),
            "reverted"
        );
        assert_eq!(
            handoff_state(false, true, Some(&broadcast("send_failed")), Some(true)),
            "unknown"
        );
        assert_eq!(handoff_state(false, true, None, Some(true)), "not_started");
        assert_eq!(handoff_state(false, true, None, None), "unknown");
        assert_eq!(handoff_state(false, true, None, Some(false)), "confirmed");
    }
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetAsideAddChainArgs {
    /// The source Safe's configured name.
    pub safe: String,
    /// The network being added.
    pub chain: String,
}

/// Whether `chain` answers, with its own chain id, on the endpoint `run_quick_setup` uses (the first
/// configured one), within a short bound. `None` when the chain has no configured endpoint.
pub(crate) async fn run_endpoint_reachable(
    settings: &crate::settings::Settings,
    chain: &str,
) -> Option<bool> {
    let endpoint = settings.rpc_urls.get(chain)?.list().into_iter().next()?;
    let expected = crate::chain::chain_id_for(chain)?;
    let Ok(url) = endpoint.parse::<alloy::transports::http::reqwest::Url>() else {
        return Some(false);
    };
    use alloy::providers::Provider as _;
    let reader = alloy::providers::ProviderBuilder::new()
        .connect_http(url)
        .erased();
    Some(matches!(
        tokio::time::timeout(std::time::Duration::from_secs(4), reader.get_chain_id()).await,
        Ok(Ok(id)) if id == expected
    ))
}

#[cfg(test)]
mod setup_target_tests {
    use super::*;

    /// While the setup's own Safe is still the starter's zero-address placeholder, the status must not name
    /// another deployed Safe on that network as `batch_prerequisites.machine`; it names nothing, so the page asks.
    #[tokio::test]
    async fn a_placeholder_setup_never_borrows_another_safe_as_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service_with(dir.path(), |s| {
            let mut placeholder = s.machines["demo"].clone();
            placeholder.chain = "base".into();
            placeholder.safe = Address::ZERO;
            placeholder.module = Address::ZERO;
            placeholder.default_context = true;
            let mut other = s.machines["demo"].clone();
            other.chain = "base".into();
            other.safe = Address::repeat_byte(0x44);
            other.module = Address::repeat_byte(0x55);
            other.default_context = false;
            s.machines.clear();
            s.machines.insert("base-safe".into(), placeholder);
            s.machines.insert("another-base".into(), other);
            s.rpc_urls.insert(
                "base".into(),
                crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
            );
        })
        .await;
        let response = service
            .get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: Some("base".into()),
            }))
            .await
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(&response.content[0].as_text().unwrap().text).unwrap();
        assert!(body["safe"].is_null(), "{body}");
        assert!(
            body["batch_prerequisites"]["machine"].is_null(),
            "another Safe was named as this setup's: {}",
            body["batch_prerequisites"]
        );
    }

    /// The status carries a typed reachability check of the run's own endpoint, whether it is read by chain or by Safe.
    #[tokio::test]
    async fn the_status_says_whether_the_runs_endpoint_answers() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        for (machine, chain) in [(None, Some("mainnet")), (Some("demo"), None)] {
            let body = status_body(
                service
                    .get_onboarding_status(Parameters(OnboardingStatusArgs {
                        detail: None,
                        machine: machine.map(str::to_string),
                        chain: chain.map(str::to_string),
                    }))
                    .await
                    .unwrap(),
            );
            assert_eq!(
                body["rpc_reachable"],
                serde_json::json!({"chain": "mainnet", "reachable": false}),
                "{machine:?}/{chain:?}"
            );
        }
    }

    fn status_body(r: rmcp::model::CallToolResult) -> serde_json::Value {
        serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
    }

    /// The setup's placeholder is NOT the default context (no default at all), and one other deployed Safe is on
    /// the network. It is not the Safe being set up, so it is not named.
    #[tokio::test]
    async fn a_placeholder_that_is_not_the_default_still_blocks_the_guess() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service_with(dir.path(), |s| {
            let mut placeholder = s.machines["demo"].clone();
            placeholder.chain = "base".into();
            placeholder.safe = Address::ZERO;
            placeholder.module = Address::ZERO;
            placeholder.default_context = false;
            let mut other = placeholder.clone();
            other.safe = Address::repeat_byte(0x44);
            other.module = Address::repeat_byte(0x55);
            s.machines.clear();
            s.machines.insert("base-safe".into(), placeholder);
            s.machines.insert("another-base".into(), other);
            s.rpc_urls.insert(
                "base".into(),
                crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
            );
        })
        .await;
        let body = status_body(
            service
                .get_onboarding_status(Parameters(OnboardingStatusArgs {
                    detail: None,
                    machine: None,
                    chain: Some("base".into()),
                }))
                .await
                .unwrap(),
        );
        assert!(
            body["batch_prerequisites"]["machine"].is_null(),
            "{}",
            body["batch_prerequisites"]
        );
    }

    /// Add a network whose destination network already has an unrelated deployed Safe. With the source named, only
    /// the Safe at the source's address is named (`add_chain_destination`); a chain-only read names the unrelated
    /// one only as a guess (`single_deployed`), which the page never adopts.
    #[tokio::test]
    async fn add_a_network_names_only_the_safe_at_the_sources_address() {
        let dir = tempfile::tempdir().unwrap();
        let source_address = Address::repeat_byte(0x11);
        let service = crate::tools::tests::offline_service_with(dir.path(), |s| {
            let mut source = s.machines["demo"].clone();
            source.chain = "base".into();
            source.safe = source_address;
            source.module = Address::repeat_byte(0x12);
            source.default_context = true;
            let mut unrelated = source.clone();
            unrelated.chain = "mainnet".into();
            unrelated.safe = Address::repeat_byte(0x44);
            unrelated.module = Address::repeat_byte(0x55);
            unrelated.default_context = false;
            s.machines.clear();
            s.machines.insert("base-safe".into(), source);
            s.machines.insert("unrelated-mainnet".into(), unrelated);
            s.rpc_urls.insert(
                "base".into(),
                crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
            );
        })
        .await;
        let read = |machine: Option<&str>| {
            let service = &service;
            let machine = machine.map(str::to_string);
            async move {
                status_body(
                    service
                        .get_onboarding_status(Parameters(OnboardingStatusArgs {
                            detail: None,
                            machine,
                            chain: Some("mainnet".into()),
                        }))
                        .await
                        .unwrap(),
                )
            }
        };
        let sourced = read(Some("base-safe")).await;
        assert!(
            sourced["batch_prerequisites"]["machine"].is_null(),
            "the unrelated Safe is not at the source's address: {}",
            sourced["batch_prerequisites"]
        );
        let chain_only = read(None).await;
        let p = &chain_only["batch_prerequisites"];
        assert!(
            p["machine"].is_null() || p["machine_source"] != "setup_target",
            "a chain-only guess must never read as the setup's own Safe: {p}"
        );
    }

    /// Record an add-a-network setup from `source` to `chain` whose Safe was
    /// deployed at `deployed`, as the run leaves it.
    fn record_add_chain(
        dir: &std::path::Path,
        settings: &crate::settings::Settings,
        source: &str,
        chain: &str,
        deployed: Address,
    ) {
        let src = &settings.machines[source];
        let id = crate::onboard::setup_scope::Identity {
            chain: chain.into(),
            chain_id: crate::chain::chain_id_for(chain).unwrap(),
            safe: None,
            address: Some(deployed),
            module: None,
            source_safe: Some(source.into()),
            source_address: Some(src.safe),
            source_chain_id: crate::chain::chain_id_for(&src.chain),
        };
        crate::onboard::setup_scope::bind(settings, &id).unwrap();
        crate::onboard::quick_setup::Store::new(dir.join("quick-setup"))
            .put(&crate::onboard::quick_setup::Receipt {
                state: crate::onboard::quick_setup::QuickSetupState::SafeDeployed,
                chain: chain.into(),
                predicted: Some(deployed),
                actual: Some(deployed),
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
    }

    /// An owner-brought source gets a DIFFERENT address on the new network, and the new Safe sits next to an
    /// unrelated one. The destination is named from the network's add-chain record and its Safe-deployed receipt,
    /// on a chain-only read and on a sourced one, with the source identity beside it.
    #[tokio::test]
    async fn add_a_network_names_its_recorded_safe_whatever_its_address() {
        let dir = tempfile::tempdir().unwrap();
        let brought = Address::repeat_byte(0x11);
        let new_safe = Address::repeat_byte(0x66);
        let service = crate::tools::tests::offline_service_with(dir.path(), |s| {
            let mut source = s.machines["demo"].clone();
            source.chain = "base".into();
            source.safe = brought;
            source.module = Address::repeat_byte(0x12);
            source.default_context = true;
            let mut dest = source.clone();
            dest.chain = "mainnet".into();
            dest.safe = new_safe;
            dest.module = Address::repeat_byte(0x67);
            dest.default_context = false;
            let mut unrelated = dest.clone();
            unrelated.safe = Address::repeat_byte(0x44);
            unrelated.module = Address::repeat_byte(0x45);
            s.machines.clear();
            s.machines.insert("base-safe".into(), source);
            s.machines.insert("base-safe-mainnet".into(), dest);
            s.machines.insert("unrelated-mainnet".into(), unrelated);
            s.rpc_urls.insert(
                "base".into(),
                crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
            );
        })
        .await;
        record_add_chain(
            dir.path(),
            &service.settings(),
            "base-safe",
            "mainnet",
            new_safe,
        );
        for machine in [None, Some("base-safe")] {
            let body = status_body(
                service
                    .get_onboarding_status(Parameters(OnboardingStatusArgs {
                        detail: None,
                        machine: machine.map(str::to_string),
                        chain: Some("mainnet".into()),
                    }))
                    .await
                    .unwrap(),
            );
            let p = &body["batch_prerequisites"];
            assert_eq!(p["machine"], "base-safe-mainnet", "{machine:?}: {p}");
            assert_eq!(p["machine_source"], "add_chain_destination", "{p}");
            assert_eq!(p["add_chain_source"]["safe"], "base-safe", "{p}");
            assert_eq!(
                p["add_chain_source"]["address"],
                brought.to_checksum(None),
                "{p}"
            );
            assert_eq!(p["add_chain_source"]["chain_id"], 8453, "{p}");
        }
        // Once that setup is complete, the record no longer names the destination.
        crate::onboard::last_run::record(
            &crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup")),
            &crate::onboard::last_run::LastRun::now(
                "mainnet",
                "complete",
                true,
                None,
                None,
                vec![],
            ),
        );
        let body = status_body(
            service
                .get_onboarding_status(Parameters(OnboardingStatusArgs {
                    detail: None,
                    machine: None,
                    chain: Some("mainnet".into()),
                }))
                .await
                .unwrap(),
        );
        assert_ne!(
            body["batch_prerequisites"]["machine_source"], "add_chain_destination",
            "{}",
            body["batch_prerequisites"]
        );
    }

    /// A deployed DEFAULT Safe is not named while a setup placeholder is on the same network.
    #[tokio::test]
    async fn a_default_safe_is_not_named_beside_a_setup_placeholder() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service_with(dir.path(), |s| {
            let mut deployed = s.machines["demo"].clone();
            deployed.chain = "base".into();
            deployed.safe = Address::repeat_byte(0x44);
            deployed.module = Address::repeat_byte(0x55);
            deployed.default_context = true;
            let mut placeholder = deployed.clone();
            placeholder.safe = Address::ZERO;
            placeholder.module = Address::ZERO;
            placeholder.default_context = false;
            s.machines.clear();
            s.machines.insert("base-default".into(), deployed);
            s.machines.insert("base-setup".into(), placeholder);
            s.rpc_urls.insert(
                "base".into(),
                crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
            );
        })
        .await;
        let body = status_body(
            service
                .get_onboarding_status(Parameters(OnboardingStatusArgs {
                    detail: None,
                    machine: None,
                    chain: Some("base".into()),
                }))
                .await
                .unwrap(),
        );
        assert!(
            body["batch_prerequisites"]["machine"].is_null(),
            "{}",
            body["batch_prerequisites"]
        );
    }

    /// With no Safe named at all, two deployed Safes on the network leave
    /// the setup's Safe unknown: nothing is named.
    #[tokio::test]
    async fn two_deployed_safes_and_no_named_one_name_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service_with(dir.path(), |s| {
            let mut a = s.machines["demo"].clone();
            a.chain = "base".into();
            a.safe = Address::repeat_byte(0x44);
            a.module = Address::repeat_byte(0x55);
            a.default_context = false;
            let mut b = a.clone();
            b.safe = Address::repeat_byte(0x33);
            s.machines.clear();
            s.machines.insert("base-a".into(), a);
            s.machines.insert("base-b".into(), b);
            s.rpc_urls.insert(
                "base".into(),
                crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
            );
        })
        .await;
        let response = service
            .get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: Some("base".into()),
            }))
            .await
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(&response.content[0].as_text().unwrap().text).unwrap();
        assert!(
            body["batch_prerequisites"]["machine"].is_null(),
            "{}",
            body["batch_prerequisites"]
        );
    }
}

// Lets a test drive the real status builder with fixed linear facts (a finished working kit needs a live chain to observe).
#[cfg(test)]
thread_local! {
    pub(crate) static LINEAR_FACTS_OVERRIDE: std::cell::RefCell<Option<crate::onboard::linear::LinearFacts>> =
        const { std::cell::RefCell::new(None) };
}

/// Pure pieces of the status and generation.
#[cfg(test)]
mod stable_s1_tests {
    use super::*;

    fn temporary() -> tempfile::TempDir {
        tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
    }

    /// A batch is with the owner once its file was downloaded, or once it was handed to Safe's service and not refused.
    #[cfg(feature = "write")]
    #[test]
    fn a_batch_is_with_the_owner_once_exported_or_queued() {
        use super::super::proposal_journal as journal;
        let dir = temporary();
        let safe = Address::repeat_byte(1);
        let digest = alloy::primitives::B256::repeat_byte(2);
        assert!(!batch_handed_over(dir.path(), 1, safe, digest));
        journal::record_owner_export(dir.path(), 1, safe, digest).unwrap();
        assert!(batch_handed_over(dir.path(), 1, safe, digest));

        let other = alloy::primitives::B256::repeat_byte(3);
        let path = journal::reviewed_attempt_path(dir.path(), 1, safe, other).unwrap();
        std::fs::write(&path, b"{}").unwrap();
        assert!(batch_handed_over(dir.path(), 1, safe, other));
        journal::record_answer(
            dir.path(),
            1,
            safe,
            other,
            &serde_json::json!({"outcome": "refused"}),
        )
        .unwrap();
        assert!(
            !batch_handed_over(dir.path(), 1, safe, other),
            "a refused attempt is not handed over"
        );
    }

    /// Chat never promises protection turns on by itself.
    #[test]
    fn the_chat_protection_line_promises_no_automatic_start() {
        let mut d = serde_json::json!({
            "words": "Orbit also turns on protection: up to 0.0010 ETH from your agent's wallet to its protection wallet, plus network fees of at most 0.0002 ETH.",
            "protection_revision": "0x01",
        });
        chat_protection_words(&mut d);
        let words = d["words"].as_str().unwrap();
        assert!(!words.contains("Orbit also turns on protection"), "{words}");
        assert!(
            words.contains("asks you once to approve protection"),
            "{words}"
        );
        assert!(words.contains("0.0010 ETH"), "figures kept: {words}");
        assert_eq!(d["automatic"], false);
        assert_eq!(d["protection_revision"], "0x01");
    }

    /// Plain refusals that name the `safe` argument.
    #[test]
    fn a_missing_or_ambiguous_source_names_the_safe_argument() {
        let dir = temporary();
        let mut settings: crate::settings::Settings = toml::from_str(&format!(
            "[mcp]\nposition_index_db = {:?}\naudit_log = {:?}\n",
            dir.path().join("t.db"),
            dir.path().join("audit.jsonl")
        ))
        .unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        let msg = unknown_safe_message("gone", &settings);
        assert!(msg.contains("`gone`") && msg.contains("`safe`"), "{msg}");
        for (name, chain) in [("base-safe", "base"), ("hyper-safe", "hyperevm")] {
            settings.machines.insert(
                name.into(),
                toml::from_str(&format!(
                    "chain = \"{chain}\"\nsafe = \"0x0707070707070707070707070707070707070707\"\nmodule = \"0x0000000000000000000000000000000000000000\"\n"
                ))
                .unwrap(),
            );
        }
        let msg = unknown_safe_message("gone", &settings);
        assert!(
            msg.contains("base-safe") && msg.contains("hyper-safe"),
            "{msg}"
        );
        let e = source_safe_error(&settings, "mainnet", None, "Select source_safe explicitly");
        assert!(e.message.contains("`safe`"), "{}", e.message);
        assert!(
            !e.message.contains("source_safe"),
            "plain words: {}",
            e.message
        );
        assert_eq!(e.data.as_ref().unwrap()["argument"], "safe");
        let e = source_safe_error(&settings, "mainnet", Some("nope"), "not configured");
        assert!(e.message.contains("`nope`"), "{}", e.message);
    }

    /// A planned module is not a live one.
    #[test]
    fn a_planned_module_gets_no_first_swap_quote_until_its_batch_landed() {
        use crate::onboard::quick_setup::{QuickSetupState as Step, Receipt, Store};
        let dir = temporary();
        let store = Store::new(dir.path().join("quick-setup"));
        let put = |state| {
            store
                .put(&Receipt {
                    state,
                    chain: "base".into(),
                    predicted: None,
                    actual: Some(Address::repeat_byte(9)),
                    detail: Default::default(),
                    expected_owners: None,
                    inputs: None,
                })
                .unwrap()
        };
        put(Step::ModuleDeployed);
        assert!(!module_landed(&store, "base"));
        put(Step::BatchProposed);
        assert!(module_landed(&store, "base"));
    }
}

#[cfg(test)]
mod existing_review_tests {
    /// Once the owner batch exists (and has not run), onboarding status never offers to generate it again.
    #[test]
    fn an_existing_review_is_not_offered_for_generation_again() {
        let mut prereq =
            serde_json::json!({"can_generate": true, "next": "Generate the batch for review"});
        super::mark_existing_review(&mut prereq, true, false);
        assert_eq!(prereq["can_generate"], false);
        assert_eq!(prereq["owner_batch_ready"], true);
        assert!(
            !prereq["next"].as_str().unwrap().contains("Generate"),
            "{prereq}"
        );
        // Executed already: nothing to change here.
        let mut done = serde_json::json!({"can_generate": false, "next": "x"});
        super::mark_existing_review(&mut done, true, true);
        assert_eq!(done["next"], "x");
        // No review: unchanged.
        let mut none = serde_json::json!({"can_generate": true, "next": "Generate"});
        super::mark_existing_review(&mut none, false, false);
        assert_eq!(none["can_generate"], true);
    }
}

#[cfg(test)]
#[path = "connected_safe_tests.rs"]
mod connected_safe_tests;
#[cfg(test)]
mod rail_focus_tests;
#[cfg(test)]
#[path = "rpc_adoption_tool_tests.rs"]
mod rpc_adoption_tool_tests;
#[cfg(test)]
#[path = "rpc_list_tool_tests.rs"]
mod rpc_list_tool_tests;

#[cfg(test)]
#[path = "present_subscription_quote_tests.rs"]
mod present_subscription_quote_tests;

#[cfg(all(test, feature = "write"))]
#[path = "onboarding_leftovers_tests.rs"]
mod onboarding_leftovers_tests;

/// The watchdog start after an AI app reconnect. These drive the real start gate `prepare_watchdog` runs
/// (`watchdog_start_gate`), so a check put back in front of the runtime lock fails them.
#[cfg(all(test, feature = "write", unix))]
mod watchdog_start_tests {
    use super::{StartGate, watchdog_start_gate};

    async fn gate(dir: &std::path::Path) -> Result<StartGate, rmcp::ErrorData> {
        gate_as(dir, false).await
    }
    async fn gate_as(dir: &std::path::Path, along: bool) -> Result<StartGate, rmcp::ErrorData> {
        let svc = crate::tools::tests::offline_service(dir).await;
        let settings = svc.settings();
        let cfg = svc.machine_cfg("demo").unwrap();
        let scope = crate::watchdog_runtime::Scope {
            chain_id: crate::chain::chain_id_for(&cfg.chain).unwrap(),
            safe: cfg.safe,
            module: cfg.module,
            guardian: alloy::primitives::Address::repeat_byte(9),
        };
        assert_eq!(settings.state_dir(), dir, "the fixture's own state");
        watchdog_start_gate(
            dir,
            &scope,
            "demo",
            &cfg,
            scope.guardian,
            &settings.rpc_urls,
            &|| Ok(()),
            along,
        )
        .await
    }

    /// The reconnect case: the old watchdog was ended, its heartbeat is seconds old and cycle.json names its pid,
    /// which is gone. The gate lets the start go ahead with no refusal.
    #[tokio::test]
    async fn a_fresh_heartbeat_from_a_gone_process_does_not_block_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        crate::reliability::beat_with(
            &crate::reliability::heartbeat_dir_in(state),
            "watchdog",
            chrono::Utc::now().timestamp(),
            None,
        );
        crate::watchdog_runtime::record_cycle(state, "digest", vec![], None, None, None).unwrap();
        // A pid that is gone: a child that has exited and been reaped.
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap();
        let path = crate::watchdog_runtime::directory(state).join("cycle.json");
        let mut cycle: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        cycle["pid"] = gone.into();
        std::fs::write(&path, serde_json::to_vec(&cycle).unwrap()).unwrap();
        let heartbeat = crate::reliability::heartbeat_dir_in(state).join("watchdog");
        let age = heartbeat
            .metadata()
            .unwrap()
            .modified()
            .unwrap()
            .elapsed()
            .unwrap();
        assert!(age.as_secs() < 60, "the case the old check refused");
        assert!(!crate::watchdog_runtime::load(state).unwrap().live());
        match gate(state).await {
            Ok(StartGate::Start { .. }) => {}
            Ok(StartGate::Answer(a)) => panic!("answered instead of starting: {a:?}"),
            Err(e) => panic!("refused: {}", e.message),
        }
    }

    fn turned_off(state: &std::path::Path) -> bool {
        crate::watchdog_autostart::turned_off(state).is_some()
    }
    fn turn_off(state: &std::path::Path) {
        let path = crate::watchdog_runtime::directory(state).join("turned-off.json");
        crate::watchdog_config::save(&path, b"{\"since\":1}").unwrap();
    }

    /// Protection turned off here is on again with the new watchdog's first record, healthy or not.
    /// One that ended before that leaves it off.
    #[tokio::test]
    async fn the_first_record_of_the_new_watchdog_turns_protection_back_on() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        turn_off(state);
        let me = std::process::id();
        assert!(super::recorded_start(state, me, "new").is_none());
        let starting = || Some("Starting; first verified cycle pending".to_owned());
        crate::watchdog_runtime::record(state, "old", vec![], starting()).unwrap();
        assert!(
            super::recorded_start(state, me, "new").is_none(),
            "other settings"
        );
        assert!(
            super::recorded_start(state, me + 1, "old").is_none(),
            "another process"
        );
        assert!(turned_off(state));
        crate::watchdog_runtime::record(state, "new", vec![], starting()).unwrap();
        assert!(!super::recorded_start(state, me, "new").unwrap().healthy);
        assert!(!turned_off(state));
    }

    /// Asking for protection while a watchdog runs clears it too, though it isn't healthy yet.
    #[tokio::test]
    async fn the_start_gate_turns_it_back_on_for_a_running_watchdog_only() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        turn_off(state);
        assert!(matches!(gate(state).await, Ok(StartGate::Start { .. })));
        assert!(turned_off(state), "nothing runs yet");
        // As a part of another step the start is refused, and it stays off.
        assert!(gate_as(state, true).await.is_err());
        assert!(turned_off(state));
        let toml = b"# fixture\n";
        let path = crate::watchdog_runtime::directory(state).join("watchdog.toml");
        crate::watchdog_config::save(&path, toml).unwrap();
        let svc = crate::tools::tests::offline_service(state).await;
        let cfg = svc.machine_cfg("demo").unwrap();
        let scope = crate::watchdog_runtime::Scope {
            chain_id: crate::chain::chain_id_for(&cfg.chain).unwrap(),
            safe: cfg.safe,
            module: cfg.module,
            guardian: alloy::primitives::Address::repeat_byte(9),
        };
        let digest = crate::watchdog_runtime::digest(toml);
        let error = Some("not checked yet".to_owned());
        crate::watchdog_runtime::record(state, &digest, vec![scope], error).unwrap();
        let Ok(StartGate::Answer(answer)) = gate(state).await else {
            panic!("a running watchdog is answered, not started again");
        };
        let answer = serde_json::to_string(&answer).unwrap();
        assert!(answer.contains("verifying"), "{answer}");
        assert!(!turned_off(state));
    }

    /// A running watchdog from an older Orbit is said by prepare_watchdog's "already running" answer and by
    /// health_check's watchdog entry, with the fix restart_watchdog; this version's own watchdog is not.
    #[tokio::test]
    async fn an_older_running_watchdog_is_said_by_prepare_and_health() {
        use rmcp::handler::server::wrapper::Parameters;
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        // A local RPC so health_check's reads answer at once.
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(
                |axum::Json(rpc): axum::Json<serde_json::Value>| async move {
                    let result = match rpc["method"].as_str().unwrap_or_default() {
                        "eth_blockNumber" => serde_json::json!("0x1388"),
                        "eth_chainId" => serde_json::json!("0x1"),
                        "eth_getLogs" => serde_json::json!([]),
                        _ => serde_json::json!(format!("0x{:064x}", 0)),
                    };
                    axum::Json(
                        serde_json::json!({"jsonrpc": "2.0", "id": rpc["id"], "result": result}),
                    )
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let svc = crate::tools::tests::offline_service_with(state, move |s| {
            s.rpc_urls.insert(
                "mainnet".into(),
                crate::settings::Endpoints::from(url.as_str()),
            );
            s.fork.probe = "off".into();
        })
        .await;
        let cfg = svc.machine_cfg("demo").unwrap();
        let scope = crate::watchdog_runtime::Scope {
            chain_id: crate::chain::chain_id_for(&cfg.chain).unwrap(),
            safe: cfg.safe,
            module: cfg.module,
            guardian: alloy::primitives::Address::repeat_byte(9),
        };
        let toml = b"# fixture\n".to_vec();
        let toml_path = crate::watchdog_runtime::directory(state).join("watchdog.toml");
        crate::watchdog_config::save(&toml_path, &toml).unwrap();
        let record = |version: Option<&str>| {
            let _lock = crate::watchdog_runtime::RuntimeLock::acquire(state).unwrap();
            crate::watchdog_runtime::record_cycle_status(
                state,
                &crate::watchdog_runtime::digest(&toml),
                vec![scope.clone()],
                None,
                vec![scope.clone()],
                vec![],
                vec![],
            )
            .unwrap();
            let path = crate::watchdog_runtime::directory(state).join("cycle.json");
            let mut v: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            v["version"] = serde_json::json!(version);
            std::fs::write(&path, serde_json::to_vec(&v).unwrap()).unwrap();
        };
        let text = |r: &rmcp::model::CallToolResult| -> serde_json::Value {
            match &r.content[0].raw {
                rmcp::model::RawContent::Text(t) => serde_json::from_str(&t.text).unwrap(),
                _ => panic!("expected text"),
            }
        };
        let prepare = async || match gate(state).await {
            Ok(StartGate::Answer(a)) => text(&a),
            _ => panic!("a running watchdog answers"),
        };
        let health = async || {
            let v = text(
                &svc.health_check(Parameters(crate::tools::HealthCheckArgs::default()))
                    .await
                    .unwrap(),
            );
            v["process_health"]["heartbeats"]
                .as_array()
                .or_else(|| v["heartbeats"].as_array())
                .or_else(|| {
                    v.as_object()
                        .and_then(|o| o.values().find_map(|x| x["heartbeats"].as_array()))
                })
                .expect("heartbeats")
                .iter()
                .find(|h| h["service"] == "watchdog")
                .cloned()
                .unwrap()
        };
        record(Some(crate::update_policy::RUNNING_VERSION));
        let answer = prepare().await;
        assert_eq!(answer["status"], "healthy", "{answer}");
        assert!(answer["version_note"].is_null(), "{answer}");
        assert!(health().await["version_note"].is_null());
        record(Some("0.1.3"));
        let answer = prepare().await;
        let note = answer["version_note"].as_str().expect("said");
        assert!(note.contains("older Orbit version (0.1.3)"), "{note}");
        assert!(note.contains("restart_watchdog"), "{note}");
        let entry = health().await;
        assert!(
            entry["version_note"].as_str().unwrap().contains("0.1.3"),
            "{entry}"
        );
        assert_eq!(entry["fix"], "restart_watchdog", "{entry}");
        server.abort();
    }

    /// A running watchdog holds the runtime lock: the start is refused in plain words, with a next step and no advice to migrate anything.
    #[tokio::test]
    async fn a_running_watchdog_is_refused_in_plain_words() {
        let dir = tempfile::tempdir().unwrap();
        let held = crate::watchdog_runtime::RuntimeLock::acquire(dir.path()).unwrap();
        let e = match gate(dir.path()).await {
            Err(e) => e,
            Ok(_) => panic!("one is running"),
        };
        let words = e.message.to_string();
        assert!(
            words.contains("already running on this computer"),
            "{words}"
        );
        assert!(words.contains("didn't start a second one"), "{words}");
        assert!(words.contains("restart_watchdog"), "{words}");
        assert!(!words.to_lowercase().contains("migrate"), "{words}");
        drop(held);
        assert!(
            matches!(gate(dir.path()).await, Ok(StartGate::Start { .. })),
            "free again once it has gone"
        );
    }
}

#[cfg(test)]
mod restart_hint_tests {
    /// The restart hint names the flat call, never the nested review.
    #[test]
    fn the_restart_hint_names_call_args() {
        let t = super::set_up_chain_rpc_next("base", false, true);
        assert!(t.contains("restart.call_args"), "{t}");
        assert!(t.contains("never the nested restart.review"), "{t}");
        assert!(!super::set_up_chain_rpc_next("base", false, false).contains("restart"));
    }
}

/// The status call timed per sub-read on a live-shaped Base Safe.
#[cfg(all(test, feature = "write"))]
#[path = "onboarding_status_timing_tests.rs"]
mod onboarding_status_timing_tests;

/// Whether the configured module holds code that Makina's measured factory on its chain created.
/// An unanswered read is `Err`.
async fn legacy_makina_module(
    p: &crate::chain::provider::RootProvider,
    cfg: &crate::settings::MachineConfig,
) -> Result<bool, String> {
    let Some(factory) = crate::chain::chain_id_for(&cfg.chain)
        .and_then(crate::chain::module_factory::measured_factory_for_chain)
    else {
        return Ok(false);
    };
    let code = alloy::providers::Provider::get_code_at(p, cfg.module)
        .await
        .map_err(|e| e.to_string())?;
    if code.is_empty() {
        return Ok(false);
    }
    crate::chain::module_factory::IModuleFactory::new(factory, p)
        .isMakinaXModule(cfg.module)
        .call()
        .await
        .map_err(|e| e.to_string())
}

/// The chain's current source for new modules is Orbit's provider.
fn chain_is_switched(chain: &str) -> bool {
    crate::chain::chain_id_for(chain)
        .and_then(crate::chain::module_factory::module_source_for_chain)
        .is_some_and(|s| {
            matches!(
                s,
                crate::chain::module_factory::ModuleSource::OrbitProvider { .. }
            )
        })
}

/// The module receipt the re-plan reads. On a switched chain an unreadable receipt refuses; only `Ok(None)`
/// is absent. A Makina chain keeps the old answer (unread = nothing to re-plan).
fn module_receipt_for_replan(
    store: &crate::onboard::quick_setup::Store,
    chain: &str,
    switched: bool,
) -> Result<Option<crate::onboard::quick_setup::Receipt>, McpError> {
    match store.get(
        chain,
        crate::onboard::quick_setup::QuickSetupState::ModuleDeployed,
    ) {
        Ok(r) => Ok(r),
        Err(_) if !switched => Ok(None),
        Err(e) => Err(McpError::invalid_params(
            crate::redact::scrub(&format!(
                "this wallet's module record couldn't be read ({e}); nothing was planned"
            )),
            Some(serde_json::json!({"code": "module_receipt_unreadable"})),
        )),
    }
}

/// Before re-planning a module this install has no receipt for, an earlier module receipt for ANOTHER address
/// passes the receipt path's gates (the caller has checked it is this Safe's): its step never ran
/// (`replan_decision`), and none of its addresses (its module and its own re-plan history) is enabled. Any
/// read that fails refuses. `Some((why, code))` refuses.
async fn unrecorded_prior_refusal(
    p: &crate::chain::provider::RootProvider,
    safe: alloy::primitives::Address,
    prior: &crate::onboard::quick_setup::Receipt,
) -> Option<(String, &'static str)> {
    use crate::onboard::quick_setup as qs;
    let Some(prior_module) = prior.actual else {
        return Some((
            "this wallet's module record names no module; nothing was prepared".into(),
            "module_receipt_unreadable",
        ));
    };
    let in_owner_batch =
        prior.detail.get(qs::IN_OWNER_BATCH_KEY).map(String::as_str) == Some("true");
    let code_empty = alloy::providers::Provider::get_code_at(p, prior_module)
        .await
        .map(|c| c.is_empty())
        .map_err(|e| e.to_string());
    let mut watched = match qs::replanned_from(prior) {
        Ok(list) => list,
        Err(why) => return Some((why, "module_receipt_unreadable")),
    };
    watched.push(prior_module);
    let enabled = qs::replanned_enabled(p, safe, &watched).await;
    let prior_enabled = enabled.last().cloned().unwrap_or(Ok(false));
    if let Err(why) = qs::replan_decision(in_owner_batch, code_empty, prior_enabled) {
        let code = replan_refusal_code(&why);
        return Some((why, code));
    }
    match qs::replanned_landing(&enabled) {
        Some(qs::Landing::NotLanded) => Some((qs::MODULE_NOT_LANDED.into(), "module_not_landed")),
        Some(qs::Landing::CouldNotCheck(why)) => Some((
            format!("{} ({why})", qs::MODULE_REPLAN_UNREAD),
            "module_creation_unverified",
        )),
        _ => None,
    }
}

/// The re-plan history to write when moving away from `old`: the prior receipt's history, its module, and
/// `old`, so every earlier address stays watched.
fn replan_history_for(
    prior: Option<&crate::onboard::quick_setup::Receipt>,
    old: alloy::primitives::Address,
) -> Result<String, String> {
    use crate::onboard::quick_setup as qs;
    let mut list = match prior {
        Some(r) => qs::replanned_from(r)?,
        None => Vec::new(),
    };
    for a in prior.and_then(|r| r.actual).into_iter().chain([old]) {
        if !list.contains(&a) {
            list.push(a);
        }
    }
    Ok(list
        .iter()
        .map(|a| format!("{a:?}"))
        .collect::<Vec<_>>()
        .join(","))
}

/// A receipt-less, unenabled module on a switched chain is planned again exactly when the fresh plan lands
/// elsewhere (where it lands on the configured address, the ordinary plan already creates it there).
fn unrecorded_module_needs_replan(
    configured: alloy::primitives::Address,
    fresh: alloy::primitives::Address,
) -> bool {
    configured != fresh
}

/// The re-plan's receipt is written first with a pending marker; the config rewrite is finished from it (acting
/// process only), and a reload that fails is reported.
#[cfg(test)]
mod replan_recovery_tests {
    use super::Service;
    use crate::onboard::quick_setup as qs;
    use alloy::primitives::Address;

    async fn service(dir: &std::path::Path) -> Service {
        let svc = crate::tools::tests::offline_service(dir).await;
        let s = svc.settings();
        std::fs::write(s.config_path(), toml::to_string(&s).unwrap()).unwrap();
        let loaded = svc.apply_refresh().await;
        assert_ne!(loaded["config"], "invalid_kept_previous", "{loaded}");
        svc
    }

    fn acting(svc: &Service, dir: &std::path::Path) {
        *svc.inner.lock_role.write().unwrap() = Some(crate::single_instance::Role::Acting {
            lock_path: dir.join("lock"),
        });
    }

    /// A crash after the receipt: the receipt names the new module with the marker, the config still names the old one.
    fn half_done(svc: &Service, new: Address) -> Address {
        let s = svc.settings();
        let cfg = s.machines["demo"].clone();
        let mut r = qs::module_in_owner_batch_receipt(&cfg.chain, new, None);
        r.detail.insert(
            qs::MODULE_REPLAN_PENDING_KEY.into(),
            format!("{:?}", cfg.module),
        );
        r.detail.insert(
            qs::MODULE_REPLANNED_FROM_KEY.into(),
            format!("{:?}", cfg.module),
        );
        qs::Store::new(s.state_dir().join("quick-setup"))
            .put_atomic(&r)
            .unwrap();
        cfg.module
    }

    #[tokio::test]
    async fn a_half_done_replan_is_finished_by_the_acting_orbit_only() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path()).await;
        let new = Address::repeat_byte(0x4e);
        let old = half_done(&svc, new);
        // Not acting: refused, nothing written.
        let e = svc.finish_pending_replan("demo").unwrap_err();
        assert_eq!(e.data.unwrap()["code"], "not_acting");
        assert_eq!(svc.machine_cfg("demo").unwrap().module, old);

        acting(&svc, dir.path());
        assert!(
            svc.finish_pending_replan("demo").unwrap(),
            "config rewritten"
        );
        svc.refresh_after_replan().await.unwrap();
        assert_eq!(svc.machine_cfg("demo").unwrap().module, new);
        let r = qs::Store::new(svc.settings().state_dir().join("quick-setup"))
            .get(
                &svc.settings().machines["demo"].chain,
                qs::QuickSetupState::ModuleDeployed,
            )
            .unwrap()
            .unwrap();
        assert!(
            !r.detail.contains_key(qs::MODULE_REPLAN_PENDING_KEY),
            "{r:?}"
        );
        assert_eq!(qs::replanned_from(&r).unwrap(), vec![old]);
        // Nothing pending any more: a no-op.
        assert!(!svc.finish_pending_replan("demo").unwrap());
    }

    /// The crash came after the config rewrite: only the marker is cleared.
    #[tokio::test]
    async fn a_replan_whose_config_was_written_only_clears_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path()).await;
        acting(&svc, dir.path());
        let new = Address::repeat_byte(0x4e);
        let old = half_done(&svc, new);
        crate::safe_config::rewrite_module(&svc.settings().config_path(), "demo", old, new)
            .unwrap();
        svc.refresh_after_replan().await.unwrap();
        assert!(!svc.finish_pending_replan("demo").unwrap());
        assert!(svc.pending_replan("demo").unwrap().is_none());
    }

    /// The receipt-less case re-plans exactly when the fresh plan lands elsewhere; a chain on `source = "makina"`
    /// is never asked.
    #[tokio::test]
    async fn an_unrecorded_module_on_a_makina_chain_is_left_alone() {
        crate::chain::module_factory::use_makina_sources_on_this_thread();
        let a = Address::repeat_byte(0x0a);
        assert!(super::unrecorded_module_needs_replan(
            a,
            Address::repeat_byte(0x0b)
        ));
        assert!(!super::unrecorded_module_needs_replan(a, a));
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path()).await;
        let cfg = svc.machine_cfg("demo").unwrap();
        // No receipt, Makina source: unchanged, no RPC needed (it's dead).
        let same = svc
            .replan_module_if_updated("demo", cfg.clone())
            .await
            .unwrap();
        assert_eq!(same.module, cfg.module);
    }

    /// With no `[modules]` setting, a setup whose module an earlier release planned on Makina's factory (a
    /// receipt with no source keys naming the configured module) is never planned again: unchanged, and no
    /// chain read is needed (the connection is dead).
    #[tokio::test]
    async fn a_module_planned_on_makinas_factory_is_not_planned_again_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path()).await;
        let cfg = svc.machine_cfg("demo").unwrap();
        assert!(super::chain_is_switched(&cfg.chain));
        let store = qs::Store::new(svc.settings().state_dir().join("quick-setup"));
        store
            .put(&qs::module_in_owner_batch_receipt(
                &cfg.chain, cfg.module, None,
            ))
            .unwrap();
        let before = std::fs::read(svc.settings().config_path()).unwrap();
        let same = svc
            .replan_module_if_updated("demo", cfg.clone())
            .await
            .expect("a Makina receipt is left alone");
        assert_eq!(same.module, cfg.module);
        assert_eq!(std::fs::read(svc.settings().config_path()).unwrap(), before);
        // Its batch is held to the Makina rule, not the provider's.
        assert!(!svc.module_from_orbit_provider(&cfg));
        assert!(!svc.enable_only_with_creation(&cfg).await);
    }

    /// With no `[modules]` setting, a configured module this install has no record of that Makina's factory
    /// created and the Safe hasn't switched on yet is kept as configured: not planned again, and its batch may
    /// switch it on. One the factory didn't create is held to the provider rule.
    #[tokio::test]
    async fn an_unrecorded_makina_module_is_kept_as_configured_by_default() {
        use crate::chain::module_factory as mf;
        use crate::onboard::rpc_stub_tests_support as rpc;
        use alloy::sol_types::{SolCall as _, SolValue as _};
        let safe = Address::repeat_byte(0xb0);
        let module = Address::repeat_byte(0xb1);
        for made_by_makina in [true, false] {
            let stub = rpc::state(100, 0x11);
            {
                let mut st = stub.lock().unwrap();
                st.chain_id = 1;
                st.code_from = Some((module, 0));
                st.calls.insert(
                    (
                        safe,
                        crate::chain::module::ISafe::isModuleEnabledCall::new((module,))
                            .abi_encode(),
                    ),
                    false.abi_encode(),
                );
                st.calls.insert(
                    (
                        mf::ETHEREUM_MODULE_FACTORY,
                        mf::IModuleFactory::isMakinaXModuleCall::new((module,)).abi_encode(),
                    ),
                    made_by_makina.abi_encode(),
                );
            }
            let url = rpc::serve(stub.clone()).await;
            let dir = tempfile::tempdir().unwrap();
            let svc = service(dir.path()).await;
            let mut s = svc.settings();
            s.rpc_urls = toml::from_str(&format!("mainnet = \"{url}\"")).unwrap();
            let demo = s.machines.get_mut("demo").unwrap();
            demo.safe = safe;
            demo.module = module;
            crate::connections_approved::record(&s, "mainnet", std::slice::from_ref(&url)).unwrap();
            std::fs::write(s.config_path(), toml::to_string(&s).unwrap()).unwrap();
            let loaded = svc.apply_refresh().await;
            assert_ne!(loaded["config"], "invalid_kept_previous", "{loaded}");
            acting(&svc, dir.path());
            let cfg = svc.machine_cfg("demo").unwrap();
            assert!(super::chain_is_switched(&cfg.chain));
            assert_eq!(
                super::legacy_makina_module(svc.providers().get(&cfg.chain).unwrap(), &cfg).await,
                Ok(made_by_makina)
            );
            assert_eq!(
                svc.enable_only_with_creation(&cfg).await,
                !made_by_makina,
                "made by Makina's factory: {made_by_makina}"
            );
            if made_by_makina {
                let before = std::fs::read(svc.settings().config_path()).unwrap();
                let same = svc
                    .replan_module_if_updated("demo", cfg.clone())
                    .await
                    .expect("kept as configured");
                assert_eq!(same.module, cfg.module);
                assert_eq!(std::fs::read(svc.settings().config_path()).unwrap(), before);
                let log = stub.lock().unwrap().call_log.clone();
                assert!(
                    log.iter()
                        .all(|(to, _)| *to != mf::ORBIT_PROVIDER && *to != mf::MAKINA_FACTORY_V2),
                    "{log:?}"
                );
            }
        }
    }

    /// The connection drops while Orbit checks where the planned module lands: the refusal says that trying
    /// again can help, and nothing is written.
    #[tokio::test]
    async fn a_cut_check_of_the_planned_module_says_retry() {
        let dir = tempfile::tempdir().unwrap();
        // Nothing answers at this service's connection.
        let svc = service(dir.path()).await;
        acting(&svc, dir.path());
        let cfg = svc.machine_cfg("demo").unwrap();
        let chain_id = crate::chain::chain_id_for(&cfg.chain).unwrap();
        let creation = crate::onboard::setup_batch::ModuleCreation {
            source: crate::chain::module_factory::module_source_for_chain(chain_id).unwrap(),
            salt: crate::chain::module_factory::module_salt(0),
        };
        qs::Store::new(svc.settings().state_dir().join("quick-setup"))
            .put(&qs::module_in_owner_batch_receipt_for(
                &cfg.chain, cfg.module, None, &creation,
            ))
            .unwrap();
        let receipt = module_receipt_bytes(&svc);
        let config = std::fs::read(svc.settings().config_path()).unwrap();
        let e = svc.replan_module_if_updated("demo", cfg).await.unwrap_err();
        assert!(e.message.contains("could not read"), "{}", e.message);
        assert_eq!(
            e.data.unwrap(),
            serde_json::json!({"code": "module_creation_unverified", "retry": true})
        );
        assert_eq!(module_receipt_bytes(&svc), receipt);
        assert_eq!(std::fs::read(svc.settings().config_path()).unwrap(), config);
    }

    /// Of the module checks' refusals only one the connection caused says retry, and a fact that couldn't be
    /// read is never called an updated module.
    #[test]
    fn only_a_connection_fault_makes_a_module_check_retryable() {
        let data = |why: &str, code: &str| super::module_step_refusal(why, code).data.unwrap();
        let cut = "error sending request for url (http://127.0.0.1:1/)";
        let unread = qs::replan_decision(true, Err(cut.into()), Ok(false)).unwrap_err();
        assert_eq!(
            super::replan_refusal_code(&unread),
            "module_creation_unverified"
        );
        assert_eq!(
            data(&unread, super::replan_refusal_code(&unread))["retry"],
            true
        );
        let ran = qs::replan_decision(true, Ok(false), Ok(true)).unwrap_err();
        assert_eq!(super::replan_refusal_code(&ran), "module_updated");
        // The approval's last reads: only an untyped connection fault gets the hint.
        let last = |why: &str, data| {
            super::cut_read_says_retry(rmcp::ErrorData::invalid_params(why.to_string(), data)).data
        };
        assert_eq!(last(cut, None).unwrap()["retry"], true);
        assert_eq!(
            last("Setup finalization: RPC chain identity changed", None),
            None
        );
        let typed = serde_json::json!({"code": "review_exists"});
        assert_eq!(last(cut, Some(typed.clone())), Some(typed));
        for (why, code) in [
            (cut, "module_receipt_unreadable"),
            (cut, "module_not_landed"),
            (
                "no RPC endpoint is set for `base`",
                "module_creation_unverified",
            ),
        ] {
            assert_eq!(data(why, code), serde_json::json!({"code": code}), "{why}");
        }
    }

    /// An unreadable receipt refuses on a switched chain, and nothing is rewritten; a Makina chain keeps the old answer.
    #[tokio::test]
    async fn an_unreadable_receipt_is_refused_not_absent() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path()).await;
        let s = svc.settings();
        let cfg = s.machines["demo"].clone();
        let store = qs::Store::new(s.state_dir().join("quick-setup"));
        let r = qs::module_in_owner_batch_receipt(&cfg.chain, Address::repeat_byte(1), None);
        store.put(&r).unwrap();
        // Garble it on disk.
        let path = s.state_dir().join("quick-setup");
        let file = walk(&path)
            .into_iter()
            .find(|p| p.to_string_lossy().contains("module"))
            .unwrap();
        std::fs::write(&file, "{not json").unwrap();
        let before = std::fs::read(s.config_path()).unwrap();
        let e = super::module_receipt_for_replan(&store, &cfg.chain, true).unwrap_err();
        assert_eq!(e.data.unwrap()["code"], "module_receipt_unreadable");
        assert_eq!(std::fs::read(s.config_path()).unwrap(), before);
        assert!(
            super::module_receipt_for_replan(&store, &cfg.chain, false)
                .unwrap()
                .is_none()
        );
    }

    fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                out.extend(walk(&e.path()));
            } else {
                out.push(e.path());
            }
        }
        out
    }

    /// A prior receipt whose module the Safe has enabled refuses the receipt-less re-plan; so does a prior receipt of
    /// another Safe, or one whose enablement can't be read.
    #[tokio::test]
    async fn a_prior_receipt_with_an_enabled_module_refuses() {
        use crate::onboard::rpc_stub_tests_support as rpc;
        use alloy::sol_types::{SolCall as _, SolValue as _};
        let safe = Address::repeat_byte(0x5a);
        let prior_module = Address::repeat_byte(0x0a);
        let prior = qs::module_in_owner_batch_receipt("base", prior_module, None);
        let mut safe_receipt = qs::module_in_owner_batch_receipt("base", safe, None);
        safe_receipt.state = qs::QuickSetupState::SafeDeployed;
        let chain = |enabled: Option<bool>| async move {
            let stub = rpc::state(100, 0x11);
            {
                let mut st = stub.lock().unwrap();
                st.chain_id = 8453;
                if let Some(enabled) = enabled {
                    st.calls.insert(
                        (
                            safe,
                            crate::chain::module::ISafe::isModuleEnabledCall::new((prior_module,))
                                .abi_encode(),
                        ),
                        enabled.abi_encode(),
                    );
                }
            }
            crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "configured").unwrap()
        };
        let p = chain(Some(true)).await;
        let (_, code) = super::unrecorded_prior_refusal(&p, safe, &prior)
            .await
            .expect("an enabled prior module refuses");
        assert_eq!(code, "module_updated");
        let p = chain(None).await;
        assert!(
            super::unrecorded_prior_refusal(&p, safe, &prior)
                .await
                .is_some()
        );
        // NON-VACUITY: never run, nothing enabled: passes.
        let p = chain(Some(false)).await;
        assert_eq!(
            super::unrecorded_prior_refusal(&p, safe, &prior).await,
            None
        );
        // Whose receipt it is.
        assert_eq!(
            qs::module_receipt_safe(&prior, Some(&safe_receipt)),
            Some(safe)
        );
        assert_eq!(qs::module_receipt_safe(&prior, None), None);
        let mut keyed = prior.clone();
        keyed.detail.insert(
            qs::MODULE_SAFE_KEY.into(),
            format!("{:?}", Address::repeat_byte(0x77)),
        );
        assert_eq!(
            qs::module_receipt_safe(&keyed, Some(&safe_receipt)),
            Some(Address::repeat_byte(0x77)),
            "the key wins over the install's Safe receipt"
        );
    }

    /// Safe A's module receipt holds the network's slot; Safe B on the same network (added with configure_safe)
    /// prepares fine when its module is enabled, and when B would need a re-plan it gets the plain refusal, with
    /// A's receipt untouched.
    async fn second_safe(
        dir: &std::path::Path,
        b_enabled: bool,
    ) -> (Service, crate::settings::MachineConfig, Vec<u8>) {
        use crate::chain::module_factory as mf;
        use crate::onboard::rpc_stub_tests_support as rpc;
        use alloy::sol_types::{SolCall as _, SolValue as _};
        // The fresh plan is stubbed on Makina's factory.
        mf::use_makina_sources_on_this_thread();
        let safe_b = Address::repeat_byte(0xb0);
        let module_b = Address::repeat_byte(0xb1);
        let stub = rpc::state(100, 0x11);
        {
            let mut st = stub.lock().unwrap();
            st.chain_id = 1;
            st.calls.insert(
                (
                    safe_b,
                    crate::chain::module::ISafe::isModuleEnabledCall::new((module_b,)).abi_encode(),
                ),
                b_enabled.abi_encode(),
            );
            // The fresh plan (Makina's factory on chain 1 in this test).
            let registry = Address::repeat_byte(0x2e);
            st.calls.insert(
                (
                    mf::BASE_MODULE_FACTORY,
                    mf::IModuleFactory::registryCall::new(()).abi_encode(),
                ),
                registry.abi_encode(),
            );
            st.calls.insert(
                (
                    registry,
                    mf::IModuleImplementationRegistry::moduleImplementationCall::new(())
                        .abi_encode(),
                ),
                Address::repeat_byte(0x1e).abi_encode(),
            );
        }
        let url = rpc::serve(stub).await;
        let svc = service(dir).await;
        let mut s = svc.settings();
        s.rpc_urls = toml::from_str(&format!("mainnet = \"{url}\"")).unwrap();
        let demo = s.machines.get_mut("demo").unwrap();
        demo.safe = safe_b;
        demo.module = module_b;
        // The stub connection, through an approved route.
        crate::connections_approved::record(&s, "mainnet", std::slice::from_ref(&url)).unwrap();
        std::fs::write(s.config_path(), toml::to_string(&s).unwrap()).unwrap();
        let loaded = svc.apply_refresh().await;
        assert_ne!(loaded["config"], "invalid_kept_previous", "{loaded}");
        acting(&svc, dir);
        // Safe A's receipts hold the network's slots.
        let st = svc.settings().state_dir();
        let store = qs::Store::new(st.join("quick-setup"));
        let mut a_safe =
            qs::module_in_owner_batch_receipt("mainnet", Address::repeat_byte(0xa0), None);
        a_safe.state = qs::QuickSetupState::SafeDeployed;
        store.put(&a_safe).unwrap();
        let mut a_module =
            qs::module_in_owner_batch_receipt("mainnet", Address::repeat_byte(0xa1), None);
        a_module.detail.insert(
            qs::MODULE_SAFE_KEY.into(),
            format!("{:?}", Address::repeat_byte(0xa0)),
        );
        store.put(&a_module).unwrap();
        let path = walk(&st.join("quick-setup"))
            .into_iter()
            .find(|p| p.to_string_lossy().contains("module"))
            .unwrap();
        let before = std::fs::read(path).unwrap();
        (svc.clone(), svc.machine_cfg("demo").unwrap(), before)
    }

    fn module_receipt_bytes(svc: &Service) -> Vec<u8> {
        let path = walk(&svc.settings().state_dir().join("quick-setup"))
            .into_iter()
            .find(|p| p.to_string_lossy().contains("module"))
            .unwrap();
        std::fs::read(path).unwrap()
    }

    #[tokio::test]
    async fn a_second_safe_with_an_enabled_module_prepares() {
        let dir = tempfile::tempdir().unwrap();
        let (svc, cfg, before) = second_safe(dir.path(), true).await;
        let prior = qs::Store::new(svc.settings().state_dir().join("quick-setup"))
            .get("mainnet", qs::QuickSetupState::ModuleDeployed)
            .unwrap();
        let same = svc
            .replan_unrecorded_module("demo", cfg.clone(), prior)
            .await
            .expect("an enabled module is left alone");
        assert_eq!(same.module, cfg.module);
        assert_eq!(module_receipt_bytes(&svc), before);
    }

    #[tokio::test]
    async fn a_second_safe_needing_a_replan_gets_the_plain_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let (svc, cfg, before) = second_safe(dir.path(), false).await;
        let prior = qs::Store::new(svc.settings().state_dir().join("quick-setup"))
            .get("mainnet", qs::QuickSetupState::ModuleDeployed)
            .unwrap();
        let e = svc
            .replan_unrecorded_module("demo", cfg.clone(), prior)
            .await
            .unwrap_err();
        assert_eq!(e.data.unwrap()["code"], "one_wallet_per_network");
        assert_eq!(e.message, qs::MODULE_ONE_WALLET_PER_NETWORK);
        assert_eq!(
            module_receipt_bytes(&svc),
            before,
            "A's receipt is untouched"
        );
        assert_eq!(svc.machine_cfg("demo").unwrap().module, cfg.module);
    }

    /// The history after the re-plan keeps the prior receipt's history, its module and the configured module.
    #[test]
    fn the_history_keeps_the_prior_module() {
        let a = Address::repeat_byte(0x0a);
        let b = Address::repeat_byte(0x0b);
        let c = Address::repeat_byte(0x0c);
        let mut prior = qs::module_in_owner_batch_receipt("base", b, None);
        prior
            .detail
            .insert(qs::MODULE_REPLANNED_FROM_KEY.into(), format!("{a:?}"));
        let h = super::replan_history_for(Some(&prior), c).unwrap();
        let mut written =
            qs::module_in_owner_batch_receipt("base", Address::repeat_byte(0x0d), None);
        written
            .detail
            .insert(qs::MODULE_REPLANNED_FROM_KEY.into(), h);
        assert_eq!(qs::replanned_from(&written).unwrap(), vec![a, b, c]);
        assert_eq!(
            super::replan_history_for(None, c).unwrap(),
            format!("{c:?}")
        );
    }

    /// The old reviews are marked superseded before the re-plan writes anything, so even a re-plan that then fails
    /// leaves the old setup marked (here the settings name neither address, so the finish refuses).
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn the_old_review_is_superseded_before_the_replan_writes() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path()).await;
        acting(&svc, dir.path());
        let s = svc.settings();
        let mut cfg = s.machines["demo"].clone();
        let old = Address::repeat_byte(0x0a);
        cfg.module = old;
        let digest = crate::tools::finalize_setup::write_test_setup_binding(
            &s.state_dir(),
            "demo",
            &cfg,
            old,
        );
        let creation = crate::onboard::setup_batch::ModuleCreation {
            source: crate::chain::module_factory::ModuleSource::OrbitProvider {
                provider: crate::chain::module_factory::ORBIT_PROVIDER,
                factory: crate::chain::module_factory::MAKINA_FACTORY_V2,
            },
            salt: alloy::primitives::B256::ZERO,
        };
        let e = svc
            .commit_replan(
                "demo",
                &cfg,
                None,
                Address::repeat_byte(0x4e),
                &creation,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(e.data.unwrap()["code"], "config_write_failed");
        assert!(
            crate::tools::finalize_setup::read_superseded(&s.state_dir(), "demo", digest).is_some()
        );
    }

    /// The re-plan keys a receipt carries survive the runner writing it again.
    #[test]
    fn the_replan_keys_are_carried() {
        let mut r = qs::module_in_owner_batch_receipt("base", Address::repeat_byte(1), None);
        r.detail
            .insert(qs::MODULE_REPLAN_PENDING_KEY.into(), "0xold".into());
        r.detail
            .insert(qs::MODULE_REPLANNED_FROM_KEY.into(), "0xa,0xb".into());
        let keys = qs::replan_keys(&r);
        assert_eq!(keys.len(), 2);
        let mut again = qs::module_in_owner_batch_receipt("base", Address::repeat_byte(1), None);
        again.detail.extend(keys);
        assert_eq!(
            again.detail.get(qs::MODULE_REPLAN_PENDING_KEY).unwrap(),
            "0xold"
        );
        assert_eq!(
            again.detail.get(qs::MODULE_REPLANNED_FROM_KEY).unwrap(),
            "0xa,0xb"
        );
        assert!(
            qs::replan_keys(&qs::module_in_owner_batch_receipt(
                "base",
                Address::ZERO,
                None
            ))
            .is_empty()
        );
    }

    #[tokio::test]
    async fn a_failed_reload_after_the_replan_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path()).await;
        std::fs::write(svc.settings().config_path(), "not = [valid").unwrap();
        let e = svc.refresh_after_replan().await.unwrap_err();
        assert_eq!(e.data.unwrap()["code"], "config_reload_failed");
        assert!(e.message.contains(qs::MODULE_REPLAN_NOT_LOADED));
    }
}

/// While the limits proposal is drafted and waiting for the owner's signature, the batch can't be prepared yet,
/// so the pending limits come first.
fn batch_prereq_next(can_generate: bool, mandate: &serde_json::Value) -> &'static str {
    if can_generate {
        return "Generate the batch for review; generation still validates and simulates it.";
    }
    let owed = mandate["required"].as_bool() == Some(true);
    let pending = mandate["pending_proposal"].as_bool() == Some(true);
    if owed && pending {
        return "The limits are drafted and waiting for a Safe owner's signature: present them with \
                present_mandate_for_signing (or on the owner page). Preparing the batch comes after.";
    }
    "Prepare the required packages and instruction root before owner approval. Existing keys and completed deployment steps are reused."
}

#[cfg(test)]
mod batch_prereq_next_tests {
    use super::batch_prereq_next;

    #[test]
    fn pending_limits_come_before_preparing_the_batch() {
        let pending = serde_json::json!({"required": true, "pending_proposal": true});
        assert!(batch_prereq_next(false, &pending).contains("present_mandate_for_signing"));
        let none = serde_json::json!({"required": true, "pending_proposal": false});
        assert!(batch_prereq_next(false, &none).starts_with("Prepare the required packages"));
        let unknown = serde_json::json!({"required": true, "pending_proposal": null});
        assert!(batch_prereq_next(false, &unknown).starts_with("Prepare the required packages"));
        assert!(batch_prereq_next(true, &pending).starts_with("Generate the batch"));
    }
}

/// Whether the setup on `chain` is past the point where its package plan may still be replaced: a Safe
/// configured on the chain, or an owner batch generated for one (`onboarding-finalization`). A binding that
/// cannot be read counts as generated.
fn plan_replace_facts(
    settings: &Settings,
    chain: &str,
) -> crate::onboard::setup_plan::ReplaceFacts {
    let target = crate::kit_chain::canonicalize(chain);
    let on_chain: Vec<_> = settings
        .machines
        .iter()
        .filter(|(_, m)| crate::kit_chain::canonicalize(&m.chain) == target)
        .collect();
    crate::onboard::setup_plan::ReplaceFacts {
        safe_deployed: on_chain.iter().any(|(_, m)| !m.safe.is_zero()),
        batch_generated: on_chain.iter().any(|(name, _)| {
            settings
                .state_dir()
                .join("onboarding-finalization")
                .join(format!("{}.json", hex::encode(name)))
                .try_exists()
                .unwrap_or(true)
        }),
    }
}

#[cfg(test)]
#[path = "add_network_plan_tests.rs"]
mod add_network_plan_tests;

/// The setup check could not run; the refusal says retrying helps, so the owner page offers Try again, never "ask your agent".
#[cfg(test)]
#[test]
fn an_unavailable_setup_check_says_retry() {
    let e = simulation_unavailable_refusal(serde_json::json!("NOT verified (x)"));
    let data = e.data.unwrap();
    assert_eq!(data["code"], "module_creation_unverified");
    assert_eq!(data["retry"], true);
    assert!(e.message.contains("try again"));
}
