//! The settings-in-batch steps the hotspot tools call, so compose,
//! batch generation and finalize stay call-site wiring. All logic is in
//! `crate::settings_consent` and the three kind modules.
use super::Service;
use crate::settings_consent::{self as consent, Kind};
use rmcp::ErrorData as McpError;

fn invalid(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
}

/// A selected kind composes only from a saved Safe-scoped draft.
pub(crate) fn require_saved(kind: Kind, exists: crate::Result<bool>) -> Result<(), McpError> {
    let (name, save, skip) = match kind {
        Kind::GasTopUp => ("Gas Top Up", "save_gas_top_up_draft", "skip_gas_top_up"),
        Kind::TokenTransfers => (
            "Token Transfers",
            "save_erc20_allowlist",
            "skip_erc20_allowlist",
        ),
        Kind::PerpMarkets => ("Trading markets", "save_perp_markets", "skip_perp_markets"),
        // Not a settings draft: nothing to save.
        Kind::ActivationSteps | Kind::ModuleCooldowns => return Ok(()),
    };
    match exists.map_err(invalid)? {
        true => Ok(()),
        false => Err(McpError::invalid_params(
            format!(
                "{name} has no saved values for this Safe. Save them with {save} and show them to the user, or {skip}. The user approves them when they sign the batch."
            ),
            Some(serde_json::json!({
                "code": "settings_not_saved",
                "kind": kind,
                "next_action": {"tool": save, "or": skip},
            })),
        )),
    }
}

/// Settings whose leaves the live root already proves are active
/// without a batch. Empty when the composition carries none.
pub(crate) fn adopt_already_active(
    state: &std::path::Path,
    snapshot: Option<&consent::Snapshot>,
    current: &crate::instructions::InstructionLibrary,
) -> Vec<consent::AdoptionRow> {
    let Some(snapshot) = snapshot else {
        return Vec::new();
    };
    let ctx = consent::AdoptContext {
        how: consent::How::AlreadyActive,
        safe_tx_hash: None,
        root: current.root(),
        at: chrono::Utc::now().timestamp(),
    };
    snapshot
        .entries
        .iter()
        .filter(|e| consent::verify_live(e, current).is_ok())
        .map(|e| consent::adopt_entry(state, e, current, &ctx))
        .collect()
}

/// Add an adoption result and its owner sentence to a tool answer.
pub(crate) fn with_adoption(answer: &mut serde_json::Value, rows: &[consent::AdoptionRow]) {
    if rows.is_empty() || !answer.is_object() {
        return;
    }
    answer["settings_adoption"] = serde_json::json!(rows);
    answer["owner_settings_summary"] = serde_json::json!(consent::owner_settings_summary(rows));
}

/// `next`, plus the relay instruction when the batch carries settings.
pub(crate) fn next_with_relay(next: String, snapshot: Option<&consent::Snapshot>) -> String {
    match snapshot {
        Some(s)
            if !s.entries.is_empty()
                || s.owner_text.sections.iter().any(|sec| {
                    matches!(sec.kind, Kind::ActivationSteps | Kind::ModuleCooldowns)
                }) =>
        {
            format!("{next} {}", consent::RELAY)
        }
        _ => next,
    }
}

/// The plain-word settings lines for a batch file's description (the
/// description is not part of the Safe transaction hash). Empty when none.
pub(crate) fn description_lines(snapshot: Option<&consent::Snapshot>) -> String {
    match snapshot {
        Some(s) if !s.owner_text.sections.is_empty() => format!(" {}", s.plain_lines().join(" ")),
        _ => String::new(),
    }
}

/// A delivery instruction, plus the relay when the batch carries settings.
pub(crate) fn delivery_with_relay(base: &str, snapshot: Option<&consent::Snapshot>) -> String {
    next_with_relay(base.to_string(), snapshot)
}

/// run_quick_setup: an omitted revision is the saved Safe-scoped draft's
/// current one (perps: the reviewable saved list). With no saved draft it
/// stays omitted, and compose answers `settings_not_saved`.
#[cfg_attr(not(feature = "write"), allow(dead_code))]
pub(crate) fn saved_revisions(
    state: &std::path::Path,
    chain: &str,
    safe: Option<alloy::primitives::Address>,
    given: (Option<String>, Option<String>, Option<String>),
) -> (Option<String>, Option<String>, Option<String>) {
    let Some(safe) = safe else {
        return given;
    };
    let gas = given.0.or_else(|| {
        crate::gas_top_up::scoped_exists(state, chain, safe)
            .ok()
            .filter(|e| *e)
            .and_then(|_| crate::gas_top_up::load_scoped(state, chain, Some(safe)).ok())
            .map(|d| d.revision)
    });
    let erc20 = given.1.or_else(|| {
        crate::erc20_allowlist::scoped_exists(state, chain, safe)
            .ok()
            .filter(|e| *e)
            .and_then(|_| crate::erc20_allowlist::load_scoped(state, chain, Some(safe)).ok())
            .map(|d| d.revision)
    });
    let perps = given
        .2
        .or_else(|| crate::perp_markets::reviewable_revision(state, safe));
    (gas, erc20, perps)
}

impl Service {
    /// Audit every adoption that left settings waiting although its root is
    /// live (not proven, or the kind could not adopt). Finalize and the
    /// unchanged-root compose both call this.
    pub(crate) fn audit_unadopted_settings(
        &self,
        tool: &str,
        machine: &str,
        rows: &[consent::AdoptionRow],
        root: alloy::primitives::B256,
    ) {
        #[cfg(feature = "write")]
        for row in rows.iter().filter(|r| {
            matches!(
                r.outcome,
                consent::AdoptOutcome::NotInLiveRoot | consent::AdoptOutcome::AdoptFailed
            )
        }) {
            self.pipeline().audit.record(
                tool,
                machine,
                "local",
                crate::safety::audit_log::AuditOutcome::Refused,
                &serde_json::json!({"kind": row.kind, "revision": row.revision, "outcome": row.outcome, "root": root})
                    .to_string(),
                None,
                None,
                None,
                Some("settings were not adopted for the live root; they stay pending"),
            );
        }
        #[cfg(not(feature = "write"))]
        let _ = (tool, machine, rows, root);
    }

    /// The read-only `approval` field of a settings read: from
    /// the draft, the approval ledger and the waiting finalization pointer.
    /// `Null` when the read has no exact Safe.
    pub(crate) fn settings_approval(
        &self,
        kind: Kind,
        chain: &str,
        machine: Option<&str>,
        safe: Option<alloy::primitives::Address>,
    ) -> serde_json::Value {
        let Some(safe) = safe else {
            return serde_json::Value::Null;
        };
        let chain = match kind {
            Kind::PerpMarkets => crate::perp_markets::CHAIN.to_string(),
            Kind::ActivationSteps | Kind::ModuleCooldowns => return serde_json::Value::Null,
            _ => match crate::gas_top_up::canonical_chain(chain) {
                Ok(c) => c.to_string(),
                Err(_) => return serde_json::json!({"state": "unknown"}),
            },
        };
        #[cfg(feature = "write")]
        let waiting = machine.and_then(|m| self.waiting_settings(m));
        #[cfg(not(feature = "write"))]
        let waiting: Option<(consent::Snapshot, Option<alloy::primitives::B256>)> = {
            let _ = machine;
            None
        };
        consent::approval_state(
            &self.settings().state_dir(),
            kind,
            &chain,
            safe,
            waiting.as_ref().map(|(snapshot, hash)| consent::Waiting {
                snapshot,
                safe_tx_hash: *hash,
            }),
        )
    }

    /// Prepare the first setup's permissions again from the saved
    /// settings, as run_quick_setup's preparation does: the recorded package
    /// selection that is installed, the saved drafts' current revisions, no
    /// fork probe. True when a new composition was made. Only reached from a
    /// stale first-setup batch (no root on chain yet), so nothing the owner
    /// already signed is replaced; a change already waiting in the Safe app
    /// stays there and its nonce still decides what can be sent.
    #[cfg(feature = "write")]
    pub(crate) async fn prepare_first_setup_again(&self, machine: &str) -> bool {
        let Ok(cfg) = self.machine_cfg(machine) else {
            return false;
        };
        let state = self.settings().state_dir();
        let Ok(Some(plan)) = crate::onboard::setup_plan::resolve(&state, &cfg.chain) else {
            return false;
        };
        let installed: Vec<String> = self
            .inner
            .packages
            .list(machine)
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.package_id)
            .collect();
        let revisions = saved_revisions(&state, &cfg.chain, Some(cfg.safe), (None, None, None));
        let args = first_setup_compose_args(machine, &plan.package_ids, &installed, revisions);
        self.compose_root(rmcp::handler::server::wrapper::Parameters(args))
            .await
            .is_ok_and(|r| !r.is_error.unwrap_or(false))
    }

    /// The snapshot a first setup batch embeds, refused when a draft
    /// moved on after compose. `None` when this batch installs no composed
    /// root or the root carries no settings.
    pub(crate) fn batch_settings_snapshot(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        onchain_root: Option<alloy::primitives::B256>,
        composed_root: Option<alloy::primitives::B256>,
    ) -> Result<Option<consent::Snapshot>, McpError> {
        let (Some(alloy::primitives::B256::ZERO), Some(root)) = (onchain_root, composed_root)
        else {
            return Ok(None);
        };
        let chain_id =
            crate::chain::chain_id_for(&cfg.chain).ok_or_else(|| invalid("Unknown setup chain"))?;
        let state = self.settings().state_dir();
        let Some(snapshot) =
            consent::load_for_root(&state, machine, root, cfg.safe, chain_id).map_err(invalid)?
        else {
            return Ok(None);
        };
        let stale = consent::stale_entries(&state, &snapshot).map_err(invalid)?;
        if !stale.is_empty() {
            return Err(McpError::invalid_params(
                consent::CHANGED_AFTER_COMPOSE,
                Some(serde_json::json!({
                    "code": consent::CHANGED_AFTER_COMPOSE_CODE,
                    "kinds": stale,
                    "next_action": {"tool": "compose_root"},
                })),
            ));
        }
        Ok(Some(snapshot))
    }

    /// The `settings_review` a compose or batch response carries: the bound
    /// one when the response names a reviewed batch, else the composed one.
    pub(crate) fn settings_review_for(
        &self,
        machine: &str,
        reviewed_batch: &serde_json::Value,
        composed: Option<&consent::Snapshot>,
    ) -> serde_json::Value {
        if reviewed_batch.is_null() {
            return composed.map_or(serde_json::Value::Null, consent::Snapshot::review);
        }
        #[cfg(feature = "write")]
        {
            self.bound_settings_review(machine, reviewed_batch)
        }
        #[cfg(not(feature = "write"))]
        {
            let _ = machine;
            serde_json::Value::Null
        }
    }

    /// Build the sealed settings snapshot for a composition from the drafts
    /// it bound and skipped.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compose_settings_snapshot(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        chain_id: u64,
        existing: &[crate::compose::CaliberPosition],
        composed: &[crate::compose::CaliberPosition],
        library: &crate::instructions::InstructionLibrary,
        gas_draft: Option<&crate::gas_top_up::GasTopUpDraft>,
        gas_bound: Option<&(crate::gas_top_up::ConfirmedGasTopUp, consent::Approval)>,
        erc20_draft: Option<&crate::erc20_allowlist::Erc20AllowlistDraft>,
        perp_draft: Option<&crate::perp_markets::Draft>,
        identity: &crate::compose::SubscriberIdentity,
        // The package steps this root carries or drops.
        also: Vec<consent::Row>,
    ) -> Result<Option<consent::Snapshot>, McpError> {
        let mut bound = Vec::new();
        let mut skipped = Vec::new();
        if let Some((values, approval)) = gas_bound {
            bound.push(consent::Bound::gas(values, *approval));
        } else if gas_draft.is_some_and(|d| d.skipped) {
            skipped.push(Kind::GasTopUp);
        }
        if let Some(d) = erc20_draft {
            if d.skipped {
                skipped.push(Kind::TokenTransfers);
            } else {
                let (values, approval) =
                    crate::erc20_allowlist::bind_for_batch(d, &cfg.chain).map_err(invalid)?;
                bound.push(consent::Bound::token_transfers(&values, approval));
            }
        }
        let mut leverage_sentence = None;
        if let Some(d) = perp_draft {
            if d.skipped {
                skipped.push(Kind::PerpMarkets);
            } else {
                bound.push(consent::Bound::perp_markets(d));
                leverage_sentence = Some(self.perp_leverage_sentence(Some(machine)));
            }
        }
        consent::build_snapshot(consent::Composition {
            root: library.root(),
            chain_id,
            safe: cfg.safe,
            existing,
            composed,
            library,
            bound,
            skipped,
            agent_skipped_markets: perp_draft.is_some_and(|d| d.skipped && d.skipped_by_agent),
            ctx: consent::RowsContext {
                chain: cfg.chain.clone(),
                chain_id,
                operator: identity
                    .operator_address
                    .as_deref()
                    .and_then(|a| a.parse().ok()),
                guardian: identity
                    .guardian_address
                    .as_deref()
                    .and_then(|a| a.parse().ok()),
                values: None,
                leverage_sentence,
            },
            also,
        })
        .map_err(invalid)
    }
}

#[cfg(test)]
#[path = "settings_review_tests.rs"]
mod tests;

/// The compose a re-preparation runs: the same arguments
/// run_quick_setup's onboarding compose passes, for the selected packages
/// that are installed.
#[cfg(feature = "write")]
pub(crate) fn first_setup_compose_args(
    machine: &str,
    selected: &[String],
    installed: &[String],
    revisions: (Option<String>, Option<String>, Option<String>),
) -> super::ComposeRootArgs {
    let add: Vec<super::ComposeAddPackage> = selected
        .iter()
        .filter(|id| installed.contains(id))
        .map(|id| super::ComposeAddPackage {
            package_id: id.clone(),
            position_ids: None,
        })
        .collect();
    super::ComposeRootArgs {
        gas_top_up_revision: revisions.0,
        erc20_allowlist_revision: revisions.1,
        perp_market_revision: revisions.2,
        machine: Some(machine.to_string()),
        add_packages: (!add.is_empty()).then_some(add),
        remove_position_ids: None,
        exclusion_reasons: None,
        keep_existing: None,
        accept_changed_existing: None,
        include_requirements: None,
        accept_inoperable: None,
        probe: Some(false),
        probe_positions: None,
        accept_suspect_routes: None,
        bridge_loss_cap_bps: None,
        module_cooldown_seconds: None,
    }
}
