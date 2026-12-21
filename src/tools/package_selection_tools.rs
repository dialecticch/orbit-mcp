//! Explicit pre-composition package selection. No signatures or chain writes.
use super::Service;
#[cfg(test)]
use crate::onboard::corridor;
use crate::onboard::setup_plan;
use alloy::primitives::B256;
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    schemars, tool, tool_router,
};
use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SelectSetupPackagesArgs {
    #[serde(default)]
    pub setup_scope: Option<crate::onboard::setup_scope::Scope>,
    pub chain: String,
    /// Complete explicit chain-compatible selection. Starter Kit is required
    /// on mainnet/Base; Subscription Payment Rail is required on the Base
    /// billing hub only. Optional values require separate owner confirmation.
    pub package_ids: Vec<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OwnerExportSetupArgs {
    #[serde(default)]
    pub setup_scope: Option<crate::onboard::setup_scope::Scope>,
    pub chain: String,
}
fn validate_selection(ids: &[String], chain_id: u64) -> Result<(), String> {
    let selected: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
    if selected.len() != ids.len() {
        return Err("Select each package only once.".into());
    }
    let missing: Vec<_> = setup_plan::required_package_ids(chain_id)
        .into_iter()
        .filter(|id| !selected.contains(id.as_str()))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "Required execution-chain packages are not selected: {}.",
            missing.join(", ")
        ));
    }
    // Every selected ID is checked against the authenticated, pinned catalog
    // and actual chain section below. Venue packages are valid selections too.
    Ok(())
}
/// What the owner hears after a discard. The warning about the earlier file is
/// unconditional: nothing on this machine can tell whether the owner has it, and
/// if the owners approve it anyway Orbit finishes setup with that earlier choice.
pub(super) fn discard_owner_summary() -> String {
    format!("{DISCARD_SET_ASIDE} {DISCARD_EARLIER_FILE}")
}
pub(super) const DISCARD_SET_ASIDE: &str = "The waiting setup batch was set aside. Nothing was sent and nothing changed in your Safe. Choose this network's packages again; you'll approve setup once.";
pub(super) const DISCARD_EARLIER_FILE: &str = "If you already have the earlier setup file, don't approve it; approve the new one Orbit prepares instead.";

pub(super) use super::package_tools::{paid_access_unconfirmed, unavailable_on_network};

impl Service {
    /// The digest of this Safe's bound first-setup batch when the proposal
    /// journal shows it was never queued (no attempt, or a refused one). `None`
    /// for anything else, including any record that can't be read (fail closed).
    pub(super) fn never_queued_setup_digest(&self, machine: &str) -> Option<B256> {
        #[derive(Deserialize)]
        struct Bound {
            preimage: crate::onboard::batch_show::BatchPreimage,
            #[serde(default)]
            previous: Option<serde_json::Value>,
            #[serde(default)]
            finalized: bool,
            #[serde(default)]
            kind: Option<serde_json::Value>,
        }
        let digest = self.current_reviewed_digest(machine).ok()?;
        let state = self.settings().state_dir();
        let path = state
            .join("onboarding-finalization")
            .join(format!("{}.json", hex::encode(machine)));
        let bound: Bound = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        if bound.previous.is_some() || bound.finalized || bound.kind.is_some() {
            return None;
        }
        if crate::onboard::batch_show::digest(&bound.preimage).ok()? != digest {
            return None;
        }
        match super::proposal_journal::read_reviewed_attempt(&state, &bound.preimage, digest) {
            Ok(None) => Some(digest),
            Ok(Some(a)) if a.status == super::proposal_journal::Status::Refused => Some(digest),
            _ => None,
        }
    }
}
#[tool_router(router = package_selection_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "LOCAL SETUP CONFIGURATION. Requires chain. Explicitly switch that chain's initial setup from Safe service to owner_export before owner review/proposal/execution. Preserves package selection, confirmed settings and deployment receipts. Also allowed after the setup batch was generated, while that batch was never queued in the Safe app (no proposal, or a refused one): the same reviewed batch is kept and approved from a file. Refuses a batch that was or may have been queued, an active root, or an ambiguous Safe. Never signs, submits or bypasses owner review; no automatic fallback. Name the Safe with safe once it exists; adding a network also passes source_safe and context_revision."
    )]
    pub(crate) async fn use_owner_export_for_setup(
        &self,
        Parameters(args): Parameters<OwnerExportSetupArgs>,
    ) -> Result<CallToolResult, McpError> {
        let _setup_guard = crate::onboard::setup_scope::MUTATION.lock().await;
        let network = crate::kit_chain::network_by_key(&args.chain)
            .ok_or_else(|| McpError::invalid_params("Unknown chain", None))?;
        let settings = self.settings();
        let pipeline = self.pipeline();
        let _guard = pipeline.send_lock.lock().await;
        crate::onboard::setup_scope::validate_detailed(
            &self.settings(),
            &args.chain,
            args.setup_scope.as_ref(),
        )
        .map_err(crate::onboard::setup_scope::ScopeError::into_mcp)?;
        let matches: Vec<_> = settings
            .machines
            .iter()
            .filter(|(_, c)| {
                crate::chain::chain_id_for(&c.chain) == Some(network.chain_id) && !c.safe.is_zero()
            })
            .filter(|(name, _)| {
                args.setup_scope
                    .as_ref()
                    .and_then(|s| s.destination_safe.as_ref())
                    .is_none_or(|wanted| *name == wanted)
            })
            .collect();
        if matches.len() != 1 {
            return Err(McpError::invalid_params(
                "Owner-export selection requires one unambiguous onboarding Safe on this chain",
                None,
            ));
        }
        let (name, cfg) = matches[0];
        let binding = settings
            .state_dir()
            .join("onboarding-finalization")
            .join(format!("{}.json", hex::encode(name)));
        let bound = binding
            .try_exists()
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        // The transport is not part of the reviewed digest, so the switch stays
        // open after generation while the proposal journal shows this exact
        // first-setup batch was never queued (no attempt, or a refused one). The
        // binding and its saved review are kept; anything unreadable refuses.
        let unqueued = if bound {
            self.never_queued_setup_digest(name)
        } else {
            None
        };
        if (bound && unqueued.is_none()) || cfg.rootfile.is_some() {
            return Err(McpError::invalid_params(
                "An owner batch or active local root already exists. Preserve the exact reviewed batch, signatures and proposal; this pre-review transport switch cannot replace them.",
                None,
            ));
        }
        let providers = self.providers();
        let provider = providers
            .get(&cfg.chain)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        if crate::chain::read_cache::chain_id(&provider)
            .await
            .map_err(|_| McpError::invalid_params("Cannot verify RPC chain", None))?
            != network.chain_id
            || crate::instructions::verify::fetch_onchain_root(&provider, cfg.module)
                .await
                .map_err(|_| McpError::invalid_params("Cannot verify active root", None))?
                != B256::ZERO
        {
            return Err(McpError::invalid_params(
                "This initial setup route requires the expected chain and no active root",
                None,
            ));
        }
        let current = self.machine_cfg(name)?;
        if current.safe != cfg.safe
            || current.module != cfg.module
            || current.chain != cfg.chain
            || current.rootfile.is_some()
            || binding
                .try_exists()
                .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?
                != bound
            || (bound && self.never_queued_setup_digest(name) != unqueued)
        {
            return Err(McpError::invalid_params(
                "Setup changed during transport verification; reload before retrying",
                None,
            ));
        }
        let identity = crate::onboard::setup_scope::validate_detailed(
            &self.settings(),
            &args.chain,
            args.setup_scope.as_ref(),
        )
        .map_err(crate::onboard::setup_scope::ScopeError::into_mcp)?;
        crate::onboard::setup_scope::bind(&settings, &identity)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let plan =
            setup_plan::use_owner_export_with_selection(&settings.state_dir(), network.key, name)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let mut answer = serde_json::json!({"setup_plan":plan,"next":"Resume run_quick_setup. Prepare the exact selected permissions, then generate_onboarding_batch for owner review/import/execution. Export is not execution; completion is checked on chain."});
        crate::onboard::setup_scope::add_context_revision(
            &mut answer,
            &settings,
            network.key,
            args.setup_scope.as_ref(),
        );
        Ok(CallToolResult::success(vec![Content::text(
            answer.to_string(),
        )]))
    }

    #[tool(
        description = "LOCAL SETUP CONFIGURATION. Requires chain. Discard this network's waiting first setup batch when it has not run, so the owner can choose packages again and still approve setup once. The batch is unsigned: only Orbit's review copy is set aside (kept for the record) and open signing requests for it are closed; nothing is sent and nothing on chain changes. Refuses when the batch was already sent to the Safe app (reject it there first), ran or may have run, or permissions are already active. On a Safe whose setup is complete it withdraws the waiting permission update from compose_root instead (`withdrawn: true`): the update no longer shows as waiting and its file is no longer offered; the same refusals apply. After a discarded setup batch: select_setup_packages, compose and generate_onboarding_batch again. Name the Safe with safe; adding a network also passes source_safe and context_revision."
    )]
    pub(crate) async fn discard_setup_batch(
        &self,
        Parameters(args): Parameters<OwnerExportSetupArgs>,
    ) -> Result<CallToolResult, McpError> {
        let _setup_guard = crate::onboard::setup_scope::MUTATION.lock().await;
        let network = crate::kit_chain::network_by_key(&args.chain)
            .ok_or_else(|| McpError::invalid_params("Unknown chain", None))?;
        let settings = self.settings();
        let pipeline = self.pipeline();
        let _guard = pipeline.send_lock.lock().await;
        crate::onboard::setup_scope::validate_detailed(
            &settings,
            &args.chain,
            args.setup_scope.as_ref(),
        )
        .map_err(crate::onboard::setup_scope::ScopeError::into_mcp)?;
        let matches: Vec<_> = settings
            .machines
            .iter()
            .filter(|(_, c)| {
                crate::chain::chain_id_for(&c.chain) == Some(network.chain_id) && !c.safe.is_zero()
            })
            .filter(|(name, _)| {
                args.setup_scope
                    .as_ref()
                    .and_then(|s| s.destination_safe.as_ref())
                    .is_none_or(|wanted| *name == wanted)
            })
            .collect();
        if matches.len() != 1 {
            return Err(McpError::invalid_params(
                "Discarding a setup batch needs one unambiguous Safe on this network",
                None,
            ));
        }
        let machine = matches[0].0.clone();
        if let Some(digest) = self.withdraw_waiting_update(&machine).await? {
            pipeline.audit.record(
                "discard_setup_batch",
                &machine,
                "local",
                crate::safety::audit_log::AuditOutcome::SetupBatchDiscarded,
                &serde_json::json!({
                    "chain": network.key,
                    "safe_tx_hash": format!("{digest:?}"),
                    "permission_update": true,
                })
                .to_string(),
                None,
                None,
                None,
                None,
            );
            return Ok(CallToolResult::success(vec![Content::text(
                serde_json::json!({
                    "withdrawn": true,
                    "chain": network.key,
                    "safe_tx_hash": digest,
                    "owner_summary": super::finalize_setup::withdraw::UPDATE_WITHDRAWN,
                    "next": super::finalize_setup::withdraw::UPDATE_WITHDRAWN_NEXT,
                })
                .to_string(),
            )]));
        }
        let discarded = self.discard_waiting_setup_batch(&machine).await?;
        pipeline.audit.record(
            "discard_setup_batch",
            &machine,
            "local",
            crate::safety::audit_log::AuditOutcome::SetupBatchDiscarded,
            &serde_json::json!({
                "chain": network.key,
                "safe_tx_hash": format!("{:?}", discarded.digest),
                "nonce": discarded.nonce,
                "exported": discarded.exported,
            })
            .to_string(),
            None,
            None,
            None,
            None,
        );
        let who = setup_plan::stage_who(&settings, network.key, &machine);
        let mut select_args = serde_json::json!({"chain": network.key});
        if let (Some(identity), Some(args)) = (who.identity, select_args.as_object_mut()) {
            args.extend(identity);
        }
        // The owner may hold the earlier file whatever the owner page recorded,
        // so the warning is always given; `exported` stays for the audit row.
        let owner_summary = discard_owner_summary();
        let mut answer = serde_json::json!({
            "discarded": true,
            "chain": network.key,
            "safe_tx_hash": discarded.digest,
            "owner_summary": owner_summary,
            "next_action": {"tool": "select_setup_packages", "args": select_args,
                "fill_in": ["package_ids"],
                "then": ["compose_root", "generate_onboarding_batch"]},
        });
        crate::onboard::setup_scope::add_context_revision(
            &mut answer,
            &settings,
            network.key,
            args.setup_scope.as_ref(),
        );
        Ok(CallToolResult::success(vec![Content::text(
            answer.to_string(),
        )]))
    }

    #[tool(
        description = "LOCAL SETUP CONFIGURATION. Requires chain. Switch that chain's owner batches from owner export to the Safe app queue, after an owner has approved Orbit as proposer (present_proposer_registration / submit_proposer_signature). Allowed before or after review: the reviewed transaction does not change. Preserves package selection and receipts. Refuses without the operator, on a network without Safe's service, or when the proposer is not confirmed by a current owner. Never signs or sends; then use propose_reviewed_batch. Name the Safe with safe; adding a network also passes source_safe and context_revision."
    )]
    pub(crate) async fn use_safe_service_for_setup(
        &self,
        Parameters(args): Parameters<OwnerExportSetupArgs>,
    ) -> Result<CallToolResult, McpError> {
        let _setup_guard = crate::onboard::setup_scope::MUTATION.lock().await;
        let network = crate::kit_chain::network_by_key(&args.chain)
            .ok_or_else(|| McpError::invalid_params("Unknown chain", None))?;
        let settings = self.settings();
        let operator = self.signer_operator().ok_or_else(|| {
            McpError::invalid_params(
                "Orbit has no operator wallet yet, so it cannot send changes to the Safe app",
                None,
            )
        })?;
        if network.tx_service_slug.is_none() {
            return Err(McpError::invalid_params(
                "Safe's service is not available on this network; you approve changes from a downloaded file",
                None,
            ));
        }
        let identity = crate::onboard::setup_scope::validate(
            &settings,
            &args.chain,
            args.setup_scope.as_ref(),
        )
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let matches: Vec<_> = settings
            .machines
            .iter()
            .filter(|(_, c)| {
                crate::chain::chain_id_for(&c.chain) == Some(network.chain_id) && !c.safe.is_zero()
            })
            .filter(|(name, _)| {
                args.setup_scope
                    .as_ref()
                    .and_then(|s| s.destination_safe.as_ref())
                    .is_none_or(|wanted| *name == wanted)
            })
            .collect();
        if matches.len() != 1 {
            return Err(McpError::invalid_params(
                "The Safe app route needs one unambiguous Safe on this chain",
                None,
            ));
        }
        let (name, cfg) = matches[0];
        let providers = self.providers();
        let provider = providers
            .get(&cfg.chain)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        let http = crate::onboard::service_reads::Client::for_state(&settings.state_dir());
        let delegate = crate::onboard::proposer_key::delegate_for(
            &settings.state_dir(),
            network.chain_id,
            cfg.safe,
            operator,
        );
        let presence = crate::onboard::proposer::delegate_is_registered_by_current_owner(
            &provider,
            &http,
            network.chain_id,
            cfg.safe,
            delegate,
        )
        .await
        .presence;
        if presence != crate::onboard::proposer::DelegatePresence::Registered {
            return Err(McpError::invalid_params(
                "An owner has not approved Orbit as proposer for this Safe yet (or Safe's service could not confirm it). Use present_proposer_registration first; nothing was changed.",
                None,
            ));
        }
        // The read-only proposer check above runs outside the send lock; only
        // the local plan write below takes it.
        let pipeline = self.pipeline();
        let _guard = pipeline.send_lock.lock().await;
        crate::onboard::setup_scope::bind(&settings, &identity)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let plan =
            setup_plan::use_safe_service_with_selection(&settings.state_dir(), network.key, name)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let mut answer = serde_json::json!({
            "setup_plan": plan,
            "owner_summary": "Changes for this Safe will now appear in your Safe app for you to approve.",
            "next": "Send the reviewed batch with propose_reviewed_batch (or resume run_quick_setup). Nothing was sent by this call."
        });
        crate::onboard::setup_scope::add_context_revision(
            &mut answer,
            &settings,
            network.key,
            args.setup_scope.as_ref(),
        );
        Ok(CallToolResult::success(vec![Content::text(
            answer.to_string(),
        )]))
    }

    #[tool(
        description = "LOCAL SETUP CONFIGURATION. Record the user's explicit package selection using chain and package_ids before composition or owner review. Starter Kit is required on mainnet/Base; Subscription Payment Rail is required only on the Base billing hub. Other chain-compatible authenticated catalog packages may be explicitly selected; Gas Top Up and Token Transfers remain optional. A package whose signed manifest declares a paid tier (access.min_tier basic or pro) is accepted when the curator confirms paid access for this exact Safe and tier (checked live, before composing), so the owner's chosen paid packages go in the network's first setup batch; otherwise it is refused with code paid_package_not_at_onboarding and a plain reason, except when the stored access code's perk (as the curator's code check reported it) grants that tier: the grant shows only once Orbit's key for this Safe is minted, so the package is recorded and listed in paid_access_pending, and composition, install and run_quick_setup answer code paid_access_pending (retry later, or select again without it). A code with no reported perk, or a lower one, is refused as usual. A waiting, unexecuted setup batch can be set aside with discard_setup_batch before choosing again. Verifies selected manifests against the authenticated catalog, curator pins and selected chain. Preserves owner inputs and submission route. Does not install, compose, sign, authorize optional values, or change any on-chain permission. Name the Safe with safe once it exists; adding a network also passes source_safe and context_revision."
    )]
    pub(crate) async fn select_setup_packages(
        &self,
        Parameters(args): Parameters<SelectSetupPackagesArgs>,
    ) -> Result<CallToolResult, McpError> {
        let _setup_guard = crate::onboard::setup_scope::MUTATION.lock().await;
        let pipeline = self.pipeline();
        let guard = pipeline.send_lock.lock().await;
        self.select_setup_packages_locked(args, &guard).await
    }
}

impl Service {
    /// Caller holds the shared mutation lock through selection and any coupled
    /// permission-draft change. Public tool callers acquire it above.
    pub(super) async fn select_setup_packages_locked(
        &self,
        args: SelectSetupPackagesArgs,
        _guard: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<CallToolResult, McpError> {
        crate::kit_chain::new_setup_availability(&args.chain)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let network = crate::kit_chain::network_by_key(&args.chain)
            .ok_or_else(|| McpError::invalid_params("Unknown setup chain", None))?;
        validate_selection(&args.package_ids, network.chain_id)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let settings = self.settings();
        crate::onboard::setup_scope::validate_detailed(
            &settings,
            &args.chain,
            args.setup_scope.as_ref(),
        )
        .map_err(crate::onboard::setup_scope::ScopeError::into_mcp)?;
        let prior = setup_plan::resolve(&settings.state_dir(), network.key)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?
            .ok_or_else(|| {
                McpError::invalid_params(
                    "Record owner inputs and the submission route before selecting packages.",
                    None,
                )
            })?;
        let catalog = self.fetch_catalog(&settings).await?;
        let mut selected = Vec::new();
        let mut manifests = Vec::new();
        let mut paid: Vec<(String, Option<String>, crate::packages::PackageManifest)> = Vec::new();
        for id in &args.package_ids {
            let manifest = catalog.find(id).map_err(|e| {
                McpError::invalid_params(crate::redact::scrub(&e.to_string()), e.refusal_data())
            })?;
            if catalog
                .unpinned
                .iter()
                .any(|warning| warning.starts_with(&format!("{id} ")))
            {
                return Err(McpError::invalid_params(
                    format!(
                        "Package `{id}` has no trusted curator pin; verify its curator before selecting it."
                    ),
                    None,
                ));
            }
            if !manifest.chains.contains_key(&network.chain_id.to_string()) {
                return Err(unavailable_on_network(
                    id,
                    &manifest.metadata.name,
                    network.key,
                    network.chain_id,
                ));
            }
            // The signed manifest is the only onboarding signal (no eligibility
            // flag exists); the catalog row is a cache. The same paid test
            // install_package applies.
            if crate::onboard::corridor::needs_paid_access(id, manifest) {
                paid.push((
                    id.clone(),
                    crate::packages::declared_min_tier(manifest),
                    manifest.clone(),
                ));
            }
            selected.push(serde_json::json!({"package_id":id,"version":manifest.version,"chain_id":network.chain_id,
                "integrations_ref":manifest.metadata.integrations_ref,"content_hash":catalog.content_hashes.get(id)}));
            manifests.push(manifest);
        }
        let approval_scope: Vec<_> = manifests
            .iter()
            .map(|m| crate::packages::approval_scope_for_manifest(m, network.chain_id))
            .collect();
        let sources = crate::packages::composition_sources(
            manifests,
            &crate::compose::configured_source(&settings),
            settings
                .compose
                .as_ref()
                .map(|c| c.integrations_ref.as_str())
                .unwrap_or(crate::compose::REVIEWED_INTEGRATIONS_REF),
        )
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let plan = setup_plan::SetupPlan {
            package_ids: args.package_ids.clone(),
            proposal_transport: prior.proposal_transport,
        };
        plan.validate(network.key)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        // A generated batch is already reviewable outside the UI. Never
        // invalidate its digest, signatures or proposal by changing scope.
        let matches: Vec<_> = settings
            .machines
            .iter()
            .filter(|(_, cfg)| {
                crate::kit_chain::network_by_key(&cfg.chain)
                    .is_some_and(|n| n.chain_id == network.chain_id)
            })
            .filter(|(name, _)| {
                args.setup_scope
                    .as_ref()
                    .and_then(|s| s.destination_safe.as_ref())
                    .is_none_or(|wanted| *name == wanted)
            })
            .collect();
        if matches.len() != 1 {
            return Err(McpError::invalid_params(
                "Package selection needs exactly one configured onboarding Safe on this chain.",
                None,
            ));
        }
        let (machine, cfg) = matches[0];
        // A waiting update from zero is not a first setup batch; the reopened
        // selection may still change it.
        if crate::onboard::zero_root_update::initial_binding_present(&settings.state_dir(), machine)
        {
            self.retire_stale_selection_marker(&settings.state_dir(), network.key, machine);
            let stage = setup_plan::SetupStage::BoundInitialBatch;
            return Err(McpError::invalid_params(
                setup_plan::stage_remedy(stage, network.key).message,
                Some(setup_plan::stage_refusal_data_for(
                    stage,
                    network.key,
                    Some(&setup_plan::stage_who(&settings, network.key, machine)),
                )),
            ));
        }
        // After the local "batch waiting" check above, which needs no network
        // read: a paid package goes in this network's FIRST setup batch when the
        // curator confirms paid access for this exact Safe and tier, read fresh
        // here, before anything is composed (the check install_package runs);
        // unconfirmed access refuses with a plain reason and the free selection
        // is untouched.
        // A code holder's paid package is recorded as waiting instead when the
        // code's perk is known to grant this tier: the code is claimed when
        // Orbit's key for this Safe is minted, so the grant can show after this
        // choice. It is confirmed live before composing
        // (`confirm_paid_setup_access`). Any other code keeps the normal route.
        let mut access_pending = Vec::new();
        for (id, tier, manifest) in &paid {
            if !self
                .billing_entitles_later_sitting(machine, cfg, manifest, None)
                .await
            {
                if crate::access_code::perk_covers(&settings.state_dir(), tier.as_deref()) {
                    access_pending.push((id.clone(), manifest.metadata.name.clone()));
                    continue;
                }
                return Err(paid_access_unconfirmed(
                    id,
                    &manifest.metadata.name,
                    tier.as_deref(),
                ));
            }
        }
        let providers = self.providers();
        let provider = providers
            .get(&cfg.chain)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        let chain_id = crate::chain::read_cache::chain_id(&provider)
            .await
            .map_err(|e| McpError::internal_error(crate::redact::url(&e.to_string()), None))?;
        if chain_id != network.chain_id {
            return Err(McpError::invalid_params(
                "RPC chain does not match the selected package chain.",
                None,
            ));
        }
        // Before the owner's batch creates the module, its address has no code,
        // which is root zero (see `fetch_onchain_root`).
        let root = crate::instructions::verify::fetch_onchain_root(&provider, cfg.module)
            .await
            .map_err(|e| McpError::internal_error(crate::redact::url(&e.to_string()), None))?;
        if root != B256::ZERO || cfg.rootfile.is_some() {
            // With a root in place no initial selection can ever apply, so any
            // marker goes, even one equal to the plan.
            if let Ok(true) = setup_plan::retire_pending_marker(&settings.state_dir(), machine) {
                self.pipeline().audit.record(
                    "select_setup_packages",
                    machine,
                    "local",
                    crate::safety::audit_log::AuditOutcome::SelectionMarkerRetired,
                    &serde_json::json!({"reason": setup_plan::MarkerRetirement::RootLive.as_str()})
                        .to_string(),
                    None,
                    None,
                    None,
                    None,
                );
            }
            let stage = setup_plan::SetupStage::Rooted;
            return Err(McpError::invalid_params(
                setup_plan::stage_remedy(stage, network.key).message,
                Some(setup_plan::stage_refusal_data_for(
                    stage,
                    network.key,
                    Some(&setup_plan::stage_who(&settings, network.key, machine)),
                )),
            ));
        }
        let current = self.machine_cfg(machine)?;
        let initial_binding = crate::onboard::zero_root_update::initial_binding_present(
            &settings.state_dir(),
            machine,
        );
        if current.safe != cfg.safe
            || current.module != cfg.module
            || current.chain != cfg.chain
            || current.rootfile.is_some()
            || initial_binding
        {
            return Err(McpError::invalid_params(
                "Setup changed while checking packages. Reload the current setup before selecting packages.",
                None,
            ));
        }
        let identity = crate::onboard::setup_scope::validate_detailed(
            &self.settings(),
            &args.chain,
            args.setup_scope.as_ref(),
        )
        .map_err(crate::onboard::setup_scope::ScopeError::into_mcp)?;
        crate::onboard::setup_scope::bind(&settings, &identity)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        // The facts as read live above under both locks. The refusals above
        // already rule out a root, a rootfile and a reviewed binding; the
        // receipts decide between a pre-review selection and the reopened first
        // selection.
        let facts = setup_plan::LiveSetupFacts {
            live_root_zero: root == B256::ZERO,
            initial_binding,
            rootfile: current.rootfile.is_some(),
        };
        // Check BEFORE writing: a refused request leaves no marker. A refusal
        // here is before the boundary, where a marker that differs from the plan
        // is a fail-closed guard and is kept.
        let stage =
            setup_plan::check_selection_boundary(&settings.state_dir(), network.key, &plan, &facts)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        debug_assert!(
            matches!(
                stage,
                setup_plan::SetupStage::BeforeReview | setup_plan::SetupStage::CompleteWithoutRoot
            ),
            "the live refusals above run before the boundary check"
        );
        // Fail-closed while the plan write below is in flight: if recording
        // fails, this marker keeps composition refused until a successful
        // selection or composition; no reviewed artifact is deleted.
        let pending = setup_plan::pending_marker_path(&settings.state_dir(), machine);
        let pending_bytes = serde_json::to_vec(&plan)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        crate::perms::write_private(&pending, &pending_bytes)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        setup_plan::select_before_composition(&settings.state_dir(), network.key, &plan, &facts)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let reopened = stage == setup_plan::SetupStage::CompleteWithoutRoot;
        if plan
            .package_ids
            .iter()
            .any(|id| id == "dialectic/erc20-transfers")
        {
            // An unavailable read or ambiguous multisig leaves the editable
            // draft empty; it must never guess a recipient. The wallets come from
            // the owner RECORD (after the chain agreed with it), never from a live
            // read the connection could fake: these become transfer destinations.
            if let Ok((owners, _)) =
                crate::owner::owner_pin_gate::recorded_set_for(&self.pipeline(), cfg).await
            {
                let _draft_guard = super::erc20_tools::LOCK.lock().map_err(|_| {
                    McpError::internal_error("Transfer draft lock unavailable", None)
                })?;
                crate::erc20_allowlist::initialize_for_owner_scoped(
                    &settings.state_dir(),
                    network.key,
                    &owners,
                    Some(cfg.safe),
                )
                .map_err(|e| {
                    McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                })?;
            }
        }
        let mut answer = serde_json::json!({
            "chain":network.key,"setup_plan":plan,"verified_packages":selected,"composition_required":true,
            "composition_sources":sources,
            "approval_scope": approval_scope,
            "reopened": reopened,
            "next": if reopened {
                "Your first packages are recorded. Configure any selected optional permissions, then prepare the setup; you'll approve the permissions once. No active permissions changed."
            } else {
                "Configure explicitly selected optional permissions, then prepare the setup batch. No active permissions changed."
            }
        });
        if !access_pending.is_empty() {
            answer["paid_access_pending"] = serde_json::Value::Array(
                access_pending
                    .iter()
                    .map(|(id, name)| serde_json::json!({"package_id": id, "name": name}))
                    .collect(),
            );
            answer["paid_access_pending_words"] = serde_json::json!(
                access_pending
                    .iter()
                    .map(|(_, name)| super::package_tools::paid_access_pending_words(name))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
        // What the owner's style and tier expect, beside the selection.
        if let Some(layers) = crate::onboard::layers::selection_summary(
            crate::onboard::quick_setup::recorded_tier(&self.quick_setup_store(), network.key)
                .as_deref(),
            crate::onboard::layers::recorded_style(&settings.state_dir()),
            &catalog.packages,
            network.chain_id,
            &args.package_ids,
        ) {
            answer["layers"] = layers;
        }
        crate::onboard::setup_scope::add_context_revision(
            &mut answer,
            &settings,
            network.key,
            args.setup_scope.as_ref(),
        );
        Ok(CallToolResult::success(vec![Content::text(
            answer.to_string(),
        )]))
    }

    /// Past the selection boundary no selection can be in flight, so a marker
    /// that differs from the recorded plan is only a hazard. Called with the
    /// setup mutation and send locks held.
    fn retire_stale_selection_marker(
        &self,
        state_dir: &std::path::Path,
        chain: &str,
        machine: &str,
    ) {
        if let Ok(true) = setup_plan::retire_marker_if_stale(state_dir, chain, machine) {
            self.pipeline().audit.record(
                "select_setup_packages",
                machine,
                "local",
                crate::safety::audit_log::AuditOutcome::SelectionMarkerRetired,
                &serde_json::json!({"reason": setup_plan::MarkerRetirement::StaleAfterRefusal.as_str()})
                    .to_string(),
                None,
                None,
                None,
                None,
            );
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    pub(super) const PAID_PACKAGE: &str = "dialectic/eth-yield";
    pub(super) async fn selection_fixture() -> (
        tempfile::TempDir,
        Service,
        setup_plan::SetupPlan,
        tokio::task::JoinHandle<()>,
    ) {
        use crate::packages::test_support::*;
        // Canonical, so the proposal journal's no-symlink walk accepts it on
        // macOS, where the temp dir sits behind `/var`.
        let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let base = crate::tools::tests::offline_service(dir.path()).await;
        let mut settings = base.settings();
        settings.machines.get_mut("demo").unwrap().rootfile = None;
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(|axum::Json(v): axum::Json<serde_json::Value>| async move {
                let result = match v["method"].as_str().unwrap() {
                    "eth_chainId" => serde_json::json!("0x1"),
                    // Discard pins its root read to one block.
                    "eth_blockNumber" => serde_json::json!("0x10"),
                    "eth_getCode" => serde_json::json!("0x6000"),
                    "eth_call" => serde_json::json!(format!("0x{}", "00".repeat(32))),
                    other => panic!("Unexpected RPC method {other}"),
                };
                axum::Json(serde_json::json!({"jsonrpc":"2.0","id":v["id"],"result":result}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(url));
        let ids = [
            corridor::STARTER_KIT,
            corridor::BASIC_OPS,
            "dialectic/gas-top-up",
            "dialectic/erc20-transfers",
        ];
        let mut manifests: Vec<_> = ids
            .iter()
            .map(|id| {
                let mut raw = demo_manifest(id, None);
                let section = raw["chains"]["8453"].clone();
                raw["chains"] = serde_json::json!({"1":section});
                // Selection applies install's paid test, so the free packages carry
                // no legacy charge block.
                raw.as_object_mut().unwrap().remove("subscription");
                sign_manifest(&mut raw, VECTORS_KEY);
                raw
            })
            .collect();
        // One paid-tier package in the catalog, never in the recorded plan:
        // its signed manifest is the only thing that says it costs money.
        let mut paid = demo_manifest(PAID_PACKAGE, None);
        let section = paid["chains"]["8453"].clone();
        paid["chains"] = serde_json::json!({"1":section});
        paid["access"] = serde_json::json!({"min_tier":"basic"});
        sign_manifest(&mut paid, VECTORS_KEY);
        manifests.push(paid);
        let catalog = dir.path().join("catalog.json");
        std::fs::write(
            &catalog,
            serde_json::json!({"schema_version":"1","packages":manifests}).to_string(),
        )
        .unwrap();
        settings.packages.catalog_url = Some(catalog.display().to_string());
        settings.packages.trusted_curators.insert(
            "dialectic".into(),
            "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
                .parse()
                .unwrap(),
        );
        let svc = Service::new(settings).await.unwrap();
        let plan = setup_plan::SetupPlan {
            package_ids: ids.iter().map(|id| (*id).into()).collect(),
            proposal_transport: setup_plan::ProposalTransport::SafeService,
        };
        setup_plan::record(dir.path(), "mainnet", &plan).unwrap();
        crate::tools::tests::fixture_setup_scope(&svc);
        crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"))
            .put(&crate::onboard::quick_setup::Receipt {
                state: crate::onboard::quick_setup::QuickSetupState::CollectInputs,
                chain: "mainnet".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
        (dir, svc, plan, server)
    }

    #[tokio::test]
    async fn skipping_empty_transfers_preserves_other_selected_signed_packages() {
        let (dir, svc, plan, server) = selection_fixture().await;
        crate::erc20_allowlist::save(dir.path(), "mainnet", vec![]).unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            svc.skip_erc20_allowlist(Parameters(super::super::erc20_tools::AllowlistArgs {
                chain: "mainnet".into(),
                safe: Some("demo".into()),
                expected_safe: Some(svc.settings().machines["demo"].safe),
                expected_revision: Some(
                    super::super::feature_scope::resolve(&svc.settings(), "mainnet", Some("demo"))
                        .unwrap()
                        .allowlist_draft(dir.path())
                        .unwrap()
                        .revision,
                ),
            })),
        )
        .await
        .expect("Skipping must not deadlock while amending package selection")
        .unwrap();
        let after = setup_plan::load(dir.path(), "mainnet").unwrap().unwrap();
        assert_eq!(
            after.package_ids,
            plan.package_ids[..3]
                .iter()
                .map(|id| (*id).to_owned())
                .collect::<Vec<_>>()
        );
        assert_eq!(after.proposal_transport, plan.proposal_transport);
        let draft = crate::erc20_allowlist::load_scoped(
            dir.path(),
            "mainnet",
            Some(svc.settings().machines["demo"].safe),
        )
        .unwrap();
        assert!(draft.skipped && draft.entries.is_empty());
        assert!(setup_plan::pending_marker_path(dir.path(), "demo").is_file());
        server.abort();
    }
    #[tokio::test]
    async fn a_queued_reselection_and_edit_survive_an_earlier_skip() {
        use super::super::erc20_tools::{AllowlistArgs, SaveAllowlistArgs};
        use alloy::primitives::Address;
        use std::{future::Future, task::Poll};
        let (dir, svc, plan, server) = selection_fixture().await;
        let pipeline = svc.pipeline();
        let guard = pipeline.send_lock.lock().await;
        let mut skip = std::pin::pin!(
            svc.skip_erc20_allowlist(Parameters(AllowlistArgs {
                chain: "mainnet".into(),
                safe: Some("demo".into()),
                expected_safe: Some(svc.settings().machines["demo"].safe),
                expected_revision: Some(
                    super::super::feature_scope::resolve(&svc.settings(), "mainnet", Some("demo"))
                        .unwrap()
                        .allowlist_draft(dir.path())
                        .unwrap()
                        .revision
                ),
            }))
        );
        let mut edit = std::pin::pin!(async {
            svc.select_setup_packages(Parameters(SelectSetupPackagesArgs {
                setup_scope: Some(crate::tools::tests::fixture_setup_scope(&svc)),
                chain: "mainnet".into(),
                package_ids: plan.package_ids.clone(),
            }))
            .await?;
            svc.save_erc20_allowlist(Parameters(SaveAllowlistArgs {
                chain: "mainnet".into(),
                safe: Some("demo".into()),
                expected_safe: Some(svc.settings().machines["demo"].safe),
                expected_revision: Some(
                    super::super::feature_scope::resolve(&svc.settings(), "mainnet", Some("demo"))
                        .unwrap()
                        .allowlist_draft(dir.path())
                        .unwrap()
                        .revision,
                ),
                entries: vec![crate::erc20_allowlist::Erc20AllowlistEntry {
                    token_address: Address::with_last_byte(0x11).to_checksum(None),
                    recipient: Address::with_last_byte(0x33).to_checksum(None),
                }],
            }))
            .await
        });
        // Poll in order with the mutation lock held: the later user edit must
        // remain behind the complete skip, including its draft mutation.
        std::future::poll_fn(|cx| {
            assert!(skip.as_mut().poll(cx).is_pending());
            assert!(edit.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(guard);
        let (skipped, edited) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(skip, edit)
        })
        .await
        .expect("Concurrent skip and edit must finish without recursive locking");
        skipped.unwrap();
        edited.unwrap();
        assert_eq!(
            setup_plan::load(dir.path(), "mainnet").unwrap().unwrap(),
            plan
        );
        let draft = crate::erc20_allowlist::load_scoped(
            dir.path(),
            "mainnet",
            Some(svc.settings().machines["demo"].safe),
        )
        .unwrap();
        assert!(!draft.skipped);
        assert_eq!(draft.entries.len(), 1);
        server.abort();
    }

    /// Setup selection refuses a package its curator retired with the same
    /// plain words and typed code as install.
    #[tokio::test]
    async fn a_retired_package_is_refused_at_setup_selection_with_its_code() {
        let (dir, svc, plan, server) = selection_fixture().await;
        let catalog = dir.path().join("catalog.json");
        let mut v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&catalog).unwrap()).unwrap();
        v["packages"].as_array_mut().unwrap().push(serde_json::json!({
            "package_id": "dialectic/borrow",
            "latest": "0.11.10",
            "versions": [{ "version": "0.11.10", "status": "deprecated", "manifest_url": "borrow.json" }],
        }));
        std::fs::write(&catalog, v.to_string()).unwrap();
        let mut ids = plan.package_ids.clone();
        ids.push("dialectic/borrow".into());
        let err = select(&svc, ids).await.expect_err("retired");
        assert_eq!(err.message, crate::packages::catalog::NO_LONGER_OFFERED);
        let data = err.data.clone().expect("typed refusal");
        assert_eq!(data["code"], "package_no_longer_offered");
        assert_eq!(data["retry"], false);
        server.abort();
    }

    /// A package whose signed manifest declares a paid tier is refused at
    /// onboarding with its own code until the curator confirms paid access for
    /// this Safe; the free selection is untouched. Holding a key, even one bound
    /// to this Safe, is not confirmation.
    #[tokio::test]
    async fn paid_tier_package_is_refused_until_paid_access_is_confirmed() {
        let (_dir, svc, plan, server) = selection_fixture().await;
        let mut ids = plan.package_ids.clone();
        ids.push(PAID_PACKAGE.into());
        let select = |ids: Vec<String>| {
            svc.select_setup_packages(Parameters(SelectSetupPackagesArgs {
                setup_scope: Some(crate::tools::tests::fixture_setup_scope(&svc)),
                chain: "mainnet".into(),
                package_ids: ids,
            }))
        };
        let err = tokio::time::timeout(std::time::Duration::from_secs(10), select(ids.clone()))
            .await
            .unwrap()
            .expect_err("paid package without a credential is refused");
        let data = err
            .data
            .clone()
            .unwrap_or_else(|| panic!("untyped refusal: {}", err.message));
        assert_eq!(data["code"], "paid_package_not_at_onboarding");
        assert_eq!(data["package_id"], PAID_PACKAGE);
        assert_eq!(data["min_tier"], "basic");
        assert!(
            err.message
                .contains("couldn't confirm paid access for this Safe"),
            "{}",
            err.message
        );
        // The free selection is not what was refused.
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            select(plan.package_ids.clone()),
        )
        .await
        .unwrap()
        .expect("free packages select without any credential");
        // A credential bound to another Safe does not count.
        let other = alloy::primitives::Address::repeat_byte(0x42);
        svc.inner
            .credentials
            .store(
                "dialectic",
                "sk_test_other",
                "https://feed.example",
                1_753_000_000,
                Some(other),
            )
            .unwrap();
        let err = tokio::time::timeout(std::time::Duration::from_secs(10), select(ids.clone()))
            .await
            .unwrap()
            .expect_err("a key for another Safe does not unlock a paid package here");
        let data = err
            .data
            .clone()
            .unwrap_or_else(|| panic!("untyped refusal: {}", err.message));
        assert_eq!(data["code"], "paid_package_not_at_onboarding");
        // Bound to this Safe, but the curator does not answer: holding a key
        // is not confirmed access, so the paid package is still refused.
        let safe = svc.settings().machines["demo"].safe;
        svc.inner
            .credentials
            .store(
                "dialectic",
                "sk_test_this",
                "http://127.0.0.1:9",
                1_753_000_000,
                Some(safe),
            )
            .unwrap();
        let err = tokio::time::timeout(std::time::Duration::from_secs(10), select(ids))
            .await
            .unwrap()
            .expect_err("a key without confirmed access does not unlock a paid package");
        assert_eq!(
            err.data.as_ref().map(|d| d["code"].clone()),
            Some(serde_json::json!("paid_package_not_at_onboarding")),
            "{err:?}"
        );
        server.abort();
    }

    fn required() -> Vec<String> {
        vec![corridor::STARTER_KIT.into(), corridor::BASIC_OPS.into()]
    }
    /// Base's choice re-sent on Ethereum names the package and the network in
    /// plain words, and carries Ethereum's default choice.
    #[test]
    fn a_package_missing_on_the_network_is_named_with_the_network() {
        let e = super::unavailable_on_network(
            "dialectic/basic-ops-subscribe",
            "Basic Ops",
            "mainnet",
            1,
        );
        assert!(
            e.message.contains("Basic Ops isn't available on Ethereum"),
            "{}",
            e.message
        );
        assert!(
            !e.message.contains('`') && !e.message.contains("dialectic/"),
            "{}",
            e.message
        );
        let data = e.data.unwrap();
        assert_eq!(data["code"], "package_unavailable_on_network");
        assert_eq!(data["package_id"], "dialectic/basic-ops-subscribe");
        assert_eq!(data["chain"], "mainnet");
        assert_eq!(data["chain_id"], 1);
        assert_eq!(
            data["default_package_ids"],
            serde_json::json!(super::setup_plan::required_package_ids(1))
        );
    }

    #[test]
    fn required_packages_cannot_be_omitted() {
        assert!(validate_selection(&[], 8453).is_err());
        assert!(validate_selection(&[corridor::STARTER_KIT.into()], 8453).is_err());
    }
    #[test]
    fn none_either_and_both_optional_are_explicit() {
        for optional in [
            vec![],
            vec!["dialectic/gas-top-up"],
            vec!["dialectic/erc20-transfers"],
            vec!["dialectic/gas-top-up", "dialectic/erc20-transfers"],
        ] {
            let mut ids = required();
            ids.extend(optional.into_iter().map(str::to_owned));
            assert!(validate_selection(&ids, 8453).is_ok());
        }
    }
    #[test]
    fn duplicate_selection_refused_and_catalog_validates_other_ids() {
        let mut ids = required();
        ids.push(corridor::STARTER_KIT.into());
        assert!(validate_selection(&ids, 8453).is_err());
        let mut ids = required();
        ids.push("other/unpublished".into());
        assert!(validate_selection(&ids, 8453).is_ok()); // authenticated catalog rejects it later
    }

    fn body(result: &CallToolResult) -> serde_json::Value {
        serde_json::from_str(&result.content[0].as_text().unwrap().text).unwrap()
    }
    fn put_receipt(dir: &std::path::Path, state: crate::onboard::quick_setup::QuickSetupState) {
        crate::onboard::quick_setup::Store::new(dir.join("quick-setup"))
            .put(&crate::onboard::quick_setup::Receipt {
                state,
                chain: "mainnet".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
    }
    fn bind_initial_batch(dir: &std::path::Path) {
        let binding = dir
            .join("onboarding-finalization")
            .join(format!("{}.json", hex::encode("demo")));
        std::fs::create_dir_all(binding.parent().unwrap()).unwrap();
        std::fs::write(binding, b"{}").unwrap();
    }
    async fn select(svc: &Service, ids: Vec<String>) -> Result<CallToolResult, McpError> {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            svc.select_setup_packages(Parameters(SelectSetupPackagesArgs {
                setup_scope: Some(crate::tools::tests::fixture_setup_scope(svc)),
                chain: "mainnet".into(),
                package_ids: ids,
            })),
        )
        .await
        .expect("selection must not hang")
    }

    /// A refused selection never rewrites the marker; past the boundary a
    /// marker that differs from the plan is retired, not left as a trap.
    #[tokio::test]
    async fn a_selection_refused_at_the_owner_batch_keeps_a_matching_marker_and_retires_a_stale_one()
     {
        let (dir, svc, plan, server) = selection_fixture().await;
        let marker = setup_plan::pending_marker_path(dir.path(), "demo");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        let matching = serde_json::to_vec(&plan).unwrap();
        std::fs::write(&marker, &matching).unwrap();
        bind_initial_batch(dir.path());
        let mut fewer = plan.package_ids.clone();
        fewer.pop();
        assert!(select(&svc, fewer.clone()).await.is_err());
        assert_eq!(std::fs::read(&marker).unwrap(), matching);
        let mut stale = plan.clone();
        stale.package_ids = fewer.clone();
        std::fs::write(&marker, serde_json::to_vec(&stale).unwrap()).unwrap();
        assert!(select(&svc, fewer).await.is_err());
        assert!(
            !marker.exists(),
            "a stale marker past the boundary is retired"
        );
        assert_eq!(
            setup_plan::load(dir.path(), "mainnet").unwrap().unwrap(),
            plan
        );
        server.abort();
    }

    /// Before the boundary, a marker that differs from the plan is the
    /// fail-closed guard of an interrupted selection. An unrelated refusal must
    /// leave it exactly as it was.
    #[tokio::test]
    async fn a_refusal_before_the_boundary_keeps_a_differing_marker() {
        let (dir, svc, plan, server) = selection_fixture().await;
        let marker = setup_plan::pending_marker_path(dir.path(), "demo");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        let mut interrupted = plan.clone();
        interrupted.package_ids.pop();
        let guard = serde_json::to_vec(&interrupted).unwrap();
        std::fs::write(&marker, &guard).unwrap();
        // No owner inputs on record: the boundary check refuses.
        std::fs::remove_dir_all(dir.path().join("quick-setup")).unwrap();
        let err = select(&svc, plan.package_ids.clone())
            .await
            .expect_err("no owner inputs, no selection");
        assert!(err.message.contains("owner inputs"), "{err:?}");
        assert_eq!(
            std::fs::read(&marker).unwrap(),
            guard,
            "the fail-closed marker survives an unrelated refusal"
        );
        server.abort();
    }

    /// On a rooted Safe no initial selection can ever apply, so even a marker
    /// equal to the plan is retired, and audited as root_live.
    #[tokio::test]
    async fn a_rooted_safe_retires_even_a_plan_equal_marker() {
        let (dir, seeded, plan, server) = selection_fixture().await;
        let mut settings = seeded.settings();
        settings.machines.get_mut("demo").unwrap().rootfile = Some(
            crate::settings::RootfileSource::Local(crate::tools::tests::ROOTFILE_FIXTURE.into()),
        );
        let svc = Service::new(settings).await.unwrap();
        let marker = setup_plan::pending_marker_path(dir.path(), "demo");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, serde_json::to_vec(&plan).unwrap()).unwrap();
        assert!(select(&svc, plan.package_ids.clone()).await.is_err());
        assert!(!marker.exists(), "a rooted Safe keeps no selection marker");
        let audit = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap_or_default();
        assert!(
            audit
                .lines()
                .any(|l| l.contains("selection_marker_retired") && l.contains("root_live")),
            "the retirement is audited as root_live: {audit}"
        );
        server.abort();
    }

    /// Swap-only finish (owner batch landed, root zero, nothing bound).
    #[tokio::test]
    async fn setup_that_finished_without_a_root_accepts_a_new_explicit_selection() {
        use crate::onboard::quick_setup::QuickSetupState;
        let (dir, svc, plan, server) = selection_fixture().await;
        put_receipt(dir.path(), QuickSetupState::BatchProposed);
        let reopened = vec![
            corridor::STARTER_KIT.to_string(),
            "dialectic/gas-top-up".to_string(),
        ];
        let v = body(
            &select(&svc, reopened.clone())
                .await
                .expect("reopened selection is accepted"),
        );
        assert_eq!(v["reopened"], true, "{v}");
        let next = v["next"].as_str().unwrap();
        assert!(
            next.contains("you'll approve the permissions once"),
            "{next}"
        );
        assert!(
            !next.contains("Safe owners"),
            "never imply co-owners: {next}"
        );
        let now = setup_plan::load(dir.path(), "mainnet").unwrap().unwrap();
        assert_eq!(now.package_ids, reopened);
        assert_eq!(now.proposal_transport, plan.proposal_transport);
        let marked: setup_plan::SetupPlan = serde_json::from_slice(
            &std::fs::read(setup_plan::pending_marker_path(dir.path(), "demo")).unwrap(),
        )
        .unwrap();
        assert_eq!(marked, now);
        assert!(setup_plan::selection_recorded(dir.path(), "mainnet").unwrap());
        bind_initial_batch(dir.path());
        assert!(
            select(&svc, plan.package_ids.clone()).await.is_err(),
            "closed once a batch awaits owners"
        );
        server.abort();
    }

    /// A refused select that left a marker differing from the plan (owner batch
    /// landed, root zero) recovers with one selection, and compose's scope
    /// check then accepts the plan.
    #[tokio::test]
    async fn a_safe_stuck_on_0_1_0_with_a_stale_marker_recovers_with_one_selection() {
        use crate::onboard::quick_setup::QuickSetupState;
        let (dir, svc, plan, server) = selection_fixture().await;
        put_receipt(dir.path(), QuickSetupState::BatchProposed);
        let marker = setup_plan::pending_marker_path(dir.path(), "demo");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        let mut left_by_0_1_0 = plan.clone();
        left_by_0_1_0.package_ids.push(PAID_PACKAGE.into());
        std::fs::write(&marker, serde_json::to_vec(&left_by_0_1_0).unwrap()).unwrap();
        let chosen = vec![corridor::STARTER_KIT.to_string()];
        select(&svc, chosen.clone())
            .await
            .expect("one selection repairs it");
        let now = setup_plan::load(dir.path(), "mainnet").unwrap().unwrap();
        let requested: Vec<_> = chosen
            .iter()
            .map(|id| crate::tools::ComposeAddPackage {
                package_id: id.clone(),
                position_ids: None,
            })
            .collect();
        crate::tools::compose_tools::validate_setup_composition_scope(
            &now,
            Some(&std::fs::read(&marker).unwrap()),
            &requested,
        )
        .expect("compose accepts the repaired selection");
        server.abort();
    }

    #[tokio::test]
    async fn safe_app_switch_needs_the_operator_and_a_confirmed_proposer() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let e = svc
            .use_safe_service_for_setup(Parameters(OwnerExportSetupArgs {
                setup_scope: None,
                chain: "mainnet".into(),
            }))
            .await
            .unwrap_err();
        assert!(e.message.contains("operator"), "{}", e.message);
        assert_eq!(
            crate::onboard::setup_plan::load(&svc.settings().state_dir(), "mainnet").unwrap(),
            None,
            "a refused switch writes nothing"
        );
    }

    /// A first-setup binding for `demo`, as `generate_onboarding_batch`
    /// writes it. Answers the digest and the preimage.
    fn bind_real_setup_batch(svc: &Service) -> (B256, crate::onboard::batch_show::BatchPreimage) {
        let settings = svc.settings();
        let cfg = &settings.machines["demo"];
        let preimage = crate::onboard::batch_show::BatchPreimage {
            safe: cfg.safe,
            chain_id: 1,
            nonce: 0,
            calls: vec![crate::onboard::batch_show::ShownCall {
                to: cfg.module,
                data: "0x12345678".into(),
                value: alloy::primitives::U256::ZERO,
            }],
            value_route: false,
        };
        let digest = crate::onboard::batch_show::digest(&preimage).unwrap();
        let path = settings
            .state_dir()
            .join("onboarding-finalization")
            .join(format!("{}.json", hex::encode("demo")));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let binding = serde_json::json!({
            "machine": "demo", "chain": cfg.chain, "chain_id": 1,
            "safe": cfg.safe, "module": cfg.module,
            "rootfile": "/nonexistent/root.json",
            "file_hash": B256::repeat_byte(1), "root": B256::repeat_byte(2),
            "from_block": 1, "preimage": preimage,
        });
        std::fs::write(&path, serde_json::to_vec(&binding).unwrap()).unwrap();
        assert_eq!(svc.current_reviewed_digest("demo").unwrap(), digest);
        (digest, preimage)
    }

    fn journal(
        svc: &Service,
        digest: B256,
        preimage: &crate::onboard::batch_show::BatchPreimage,
        status: crate::tools::proposal_journal::Status,
    ) {
        use crate::tools::proposal_journal::{ReviewedAttempt, persist_reviewed_attempt};
        persist_reviewed_attempt(
            &svc.settings().state_dir(),
            &ReviewedAttempt {
                schema_version: 1,
                machine: "demo".into(),
                kind: "setup".into(),
                safe_tx_hash: digest,
                preimage: preimage.clone(),
                sender: alloy::primitives::Address::with_last_byte(0xee),
                service_host: "http://127.0.0.1:1".into(),
                created_at: 1,
                status,
                rate_limited: false,
            },
            true,
        )
        .unwrap();
    }

    async fn switch_to_export(svc: &Service) -> Result<CallToolResult, McpError> {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            svc.use_owner_export_for_setup(Parameters(OwnerExportSetupArgs {
                setup_scope: Some(crate::tools::tests::fixture_setup_scope(svc)),
                chain: "mainnet".into(),
            })),
        )
        .await
        .expect("the switch must not hang")
    }

    /// Once the setup batch is generated and bound, the switch to a file stays
    /// open while that exact batch was never queued (no attempt, or a refused
    /// one). The binding is kept byte for byte.
    #[tokio::test]
    async fn export_switch_is_allowed_after_generation_while_the_batch_was_never_queued() {
        use crate::tools::proposal_journal::Status;
        for refused_first in [false, true] {
            let (dir, svc, _plan, server) = selection_fixture().await;
            let (digest, preimage) = bind_real_setup_batch(&svc);
            if refused_first {
                journal(&svc, digest, &preimage, Status::Refused);
            }
            let binding = dir
                .path()
                .join("onboarding-finalization")
                .join(format!("{}.json", hex::encode("demo")));
            let before = std::fs::read(&binding).unwrap();
            let v = body(&switch_to_export(&svc).await.expect("switch is allowed"));
            assert_eq!(v["setup_plan"]["proposal_transport"], "owner_export", "{v}");
            assert_eq!(
                setup_plan::load(dir.path(), "mainnet")
                    .unwrap()
                    .unwrap()
                    .proposal_transport,
                setup_plan::ProposalTransport::OwnerExport
            );
            assert_eq!(std::fs::read(&binding).unwrap(), before, "binding kept");
            server.abort();
        }
    }

    /// A batch that was, or may have been, queued is never offered as a file:
    /// the switch refuses and the route stays as it was.
    #[tokio::test]
    async fn export_switch_refuses_a_batch_that_was_or_may_have_been_queued() {
        use crate::tools::proposal_journal::Status;
        for status in [Status::Proposed, Status::Unknown] {
            let (dir, svc, plan, server) = selection_fixture().await;
            let (digest, preimage) = bind_real_setup_batch(&svc);
            journal(&svc, digest, &preimage, status);
            let e = switch_to_export(&svc).await.unwrap_err();
            assert!(
                e.message.contains("already exists"),
                "{status:?}: {}",
                e.message
            );
            assert_eq!(
                setup_plan::load(dir.path(), "mainnet").unwrap().unwrap(),
                plan,
                "a refused switch writes nothing"
            );
            server.abort();
        }
    }

    #[tokio::test]
    async fn export_switch_refuses_once_a_reviewed_batch_exists() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let binding = svc
            .settings()
            .state_dir()
            .join("onboarding-finalization")
            .join(format!("{}.json", hex::encode("demo")));
        std::fs::create_dir_all(binding.parent().unwrap()).unwrap();
        std::fs::write(&binding, b"{}").unwrap();
        // The configured Safe is named exactly, with its setup receipts.
        let scope = crate::tools::tests::fixture_setup_scope(&svc);
        let e = svc
            .use_owner_export_for_setup(Parameters(OwnerExportSetupArgs {
                setup_scope: Some(scope),
                chain: "mainnet".into(),
            }))
            .await
            .unwrap_err();
        assert!(e.message.contains("already exists"), "{}", e.message);
    }
}

#[cfg(test)]
mod paid_setup_tests;
